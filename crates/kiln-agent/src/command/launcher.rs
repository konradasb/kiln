//! The launcher: an intermediate process that prepares itself and then executes the command.
//!
//! A command needs its own session, terminal and user. A process can set these only for itself,
//! after `fork` and before `exec`. The agent therefore starts a second instance of itself as the
//! launcher, which replaces itself with the command. Running code between `fork` and `exec`
//! directly would be `unsafe`.

use std::collections::BTreeMap;
use std::env::ArgsOs;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::iter::Skip;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process;

use kiln_agent_protocol::Command;
use rustix::fs::fchown;
use rustix::process::{Gid, Uid, ioctl_tiocsctty, setsid};
use rustix::thread::{set_thread_groups, set_thread_res_gid, set_thread_res_uid};

use crate::accounts::{Account, id_of};
use crate::open_files;

/// The first argument of a launcher process.
pub(crate) const WORD: &str = "become-command";

/// The executable of the agent. This path remains correct if the file is replaced by an update.
pub(crate) const THIS_PROGRAM: &str = "/proc/self/exe";

/// The exit code if the command cannot be executed, as in a shell.
pub(crate) const NOT_STARTED: u8 = 126;

/// The argument for a command with a terminal, which is its standard input.
const WITH_TERMINAL: &str = "terminal";

/// The argument for a command without a terminal.
const WITHOUT_TERMINAL: &str = "pipes";

/// The argument for a command without a limit for its open files.
const UNLIMITED: &str = "unlimited";

/// The parameters of a launcher process.
#[derive(Debug)]
pub(crate) struct Launch<'a> {
    /// The command from the request.
    pub(crate) command: &'a Command,
    /// The path of the program.
    pub(crate) path: PathBuf,
    /// The complete environment.
    pub(crate) environment: &'a BTreeMap<String, String>,
    /// The user.
    pub(crate) account: &'a Account,
    /// The working directory.
    pub(crate) directory: &'a Path,
}

impl Launch<'_> {
    /// Returns the launcher process, without input and output.
    pub(crate) fn process(&self) -> process::Command {
        let mut process = process::Command::new(THIS_PROGRAM);
        let terminal = match self.command.terminal {
            Some(_) => WITH_TERMINAL,
            None => WITHOUT_TERMINAL,
        };
        let groups: Vec<_> = self.account.groups.iter().map(u32::to_string).collect();
        process
            .args([WORD, terminal])
            .args([self.account.user, self.account.group].map(|id| id.to_string()))
            .arg(groups.join(","))
            .arg(
                open_files::limit_of_commands()
                    .map_or(UNLIMITED.to_owned(), |limit| limit.to_string()),
            )
            .args([self.directory, &self.path])
            .arg(&self.command.program)
            .args(&self.command.arguments)
            .env_clear()
            .envs(self.environment);
        process
    }
}

/// Executes the command that the arguments describe. Returns only if this fails.
pub(crate) fn run(arguments: Skip<ArgsOs>) -> io::Error {
    prepare(arguments).map_or_else(
        |error| error,
        |mut command| {
            let error = command.exec();
            explain("execute the program", &error)
        },
    )
}

/// Prepares this process, and returns the command to execute.
fn prepare(mut arguments: impl Iterator<Item = OsString>) -> io::Result<process::Command> {
    let mut next = || arguments.next().ok_or(io::ErrorKind::InvalidInput);
    let has_terminal = next()? == WITH_TERMINAL;
    let (user, group, groups) = (number(&next()?)?, number(&next()?)?, next()?);
    let open_files = next()?;
    let (directory, path, name) = (next()?, next()?, next()?);
    let groups = groups.to_str().unwrap_or_default().split(',');
    let groups: Result<Vec<_>, io::Error> = groups
        .map(|group| number(group.as_ref()).map(Gid::from_raw))
        .collect();

    open_files::restore(limit(&open_files)?)?;
    // In its own process group, all processes of the command receive its signals.
    setsid()?;
    if has_terminal {
        ioctl_tiocsctty(io::stdin())
            .map_err(|error| explain("acquire the terminal", &error.into()))?;
    }
    let (user, group) = (Uid::from_raw(user), Gid::from_raw(group));
    give_streams_to(user);
    // An agent that is the init process has a protection that is not for the command. Every process
    // can write a larger value than its own.
    let _ = fs::write("/proc/self/oom_score_adj", "0");
    // Many images have a working directory that only root can enter, such as `/root`, together with
    // another user. Like runc, the agent enters it before the change of the user. Root cannot enter
    // some directories of other users on a network file system, so a second attempt follows.
    let is_entered = match std::env::set_current_dir(&directory) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => false,
        result => {
            result.map_err(|error| explain("enter the working directory", &error))?;
            true
        }
    };
    // The user is changed last, because only root can change the groups. This process has one
    // thread.
    set_thread_groups(&groups?)
        .and_then(|()| set_thread_res_gid(group, group, group))
        .and_then(|()| set_thread_res_uid(user, user, user))
        .map_err(|error| explain("change the user", &error.into()))?;
    if !is_entered {
        std::env::set_current_dir(&directory)
            .map_err(|error| explain("enter the working directory", &error))?;
    }
    let mut command = process::Command::new(path);
    command.arg0(name).args(arguments);
    Ok(command)
}

/// Makes a user the owner of the standard streams, so that the command can open them again. Many
/// images write their logs to `/dev/stdout`, which is such a path.
fn give_streams_to(user: Uid) {
    // This fails for a file on a read-only filesystem, which the command can still use.
    let _ = fchown(io::stdin(), Some(user), None);
    let _ = fchown(io::stdout(), Some(user), None);
    let _ = fchown(io::stderr(), Some(user), None);
}

/// Parses a user or group ID.
fn number(text: &std::ffi::OsStr) -> io::Result<u32> {
    let number = text.to_str().and_then(id_of);
    number.ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// Parses the limit for open files. Returns `None` if there is none.
fn limit(text: &std::ffi::OsStr) -> io::Result<Option<u64>> {
    if text == UNLIMITED {
        return Ok(None);
    }
    let limit = text.to_str().and_then(|text| text.parse().ok());
    limit
        .map(Some)
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// Adds the failed action to an error.
fn explain(action: &str, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("cannot {action}: {error}"))
}
