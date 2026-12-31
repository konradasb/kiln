//! Execution of commands for the host.

pub(crate) mod launcher;
pub(crate) mod session;
mod streams;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use kiln_agent_protocol::{Command, Ending, Reason};

use crate::accounts::Account;
use crate::service::ServiceError;
use launcher::Launch;
use session::{Role, Session};

/// The default value of `PATH`.
pub(crate) const DEFAULT_PATH: &str =
    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Runs a command, and transfers its input and output until it exits. `inherited` contains the
/// environment variables of all commands in this guest.
pub(crate) fn run(
    command: &Command,
    connection: &File,
    inherited: &BTreeMap<String, String>,
) -> Result<Ending, ServiceError> {
    let account = Account::of_command(command.user.as_deref())?;
    let directory = directory_of(command, &account)?;
    let environment = environment_of(command, &account, inherited);
    let search_path = environment.get("PATH").map_or("", String::as_str);
    let launch = Launch {
        path: find_program(&command.program, search_path, &directory)?,
        command,
        environment: &environment,
        account: &account,
        directory: &directory,
    };
    Session::start(&launch, Role::Requested)?.serve(connection)
}

/// Returns the working directory of a command.
fn directory_of(command: &Command, account: &Account) -> Result<PathBuf, ServiceError> {
    let Some(directory) = &command.directory else {
        let home = PathBuf::from(&account.home);
        // The home directory of many service users does not exist.
        return Ok(if home.is_dir() { home } else { "/".into() });
    };
    // The launcher enters the directory before it executes the program, whose path can be relative
    // to the directory.
    let path = Path::new("/").join(directory);
    if !path.is_dir() {
        let message = format!("the directory {directory} does not exist in the guest");
        return Err(ServiceError::new(Reason::NotFound, message));
    }
    Ok(path)
}

/// Returns the environment of a command. It does not include the environment of the agent.
///
/// The home directory is that of the user of this command, which can be another user than that of
/// the inherited environment.
fn environment_of(
    command: &Command,
    account: &Account,
    inherited: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let of_account = [
        ("HOME", &account.home),
        ("USER", &account.name),
        ("LOGNAME", &account.name),
    ];
    let of_account = of_account.map(|(name, value)| (name.to_owned(), value.clone()));
    let mut environment = BTreeMap::from([("PATH".to_owned(), DEFAULT_PATH.to_owned())]);
    environment.extend(inherited.clone());
    environment.extend(of_account);
    environment.extend(command.environment.clone());
    environment
}

/// Finds a program like a shell: a plain name is searched in `PATH`, and a path is used directly.
pub(crate) fn find_program(
    program: &str,
    search_path: &str,
    directory: &Path,
) -> Result<PathBuf, ServiceError> {
    let candidates: Vec<_> = if program.contains('/') {
        vec![directory.join(program)]
    } else {
        let places = search_path.split(':').filter(|place| !place.is_empty());
        places
            .map(|place| directory.join(place).join(program))
            .collect()
    };
    let mut is_there = false;
    for candidate in candidates {
        let Ok(metadata) = fs::metadata(&candidate) else {
            continue;
        };
        if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 {
            return Ok(candidate);
        }
        is_there = true;
    }
    Err(if is_there {
        let message = format!("`{program}` is not an executable file");
        ServiceError::new(Reason::NotPermitted, message)
    } else {
        ServiceError::new(
            Reason::NotFound,
            format!("the program `{program}` does not exist in the guest"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason(result: Result<PathBuf, ServiceError>) -> Reason {
        match result {
            Err(ServiceError::Refused(refusal)) => refusal.reason,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_program_is_found_as_by_a_shell() {
        let root = Path::new("/");
        let find = |program, path| find_program(program, path, root);
        assert_eq!(find("sh", "/nowhere::/bin").unwrap(), Path::new("/bin/sh"));
        assert_eq!(find("/bin/sh", "").unwrap(), Path::new("/bin/sh"));
        assert_eq!(find("bin/sh", "").unwrap(), Path::new("/bin/sh"));
        assert_eq!(reason(find("sh", "/nowhere")), Reason::NotFound);
        assert_eq!(reason(find("", "/bin")), Reason::NotPermitted);
        assert_eq!(reason(find("/proc/version", "")), Reason::NotPermitted);
    }

    #[test]
    fn a_relative_directory_is_below_the_root() {
        let command = Command {
            directory: Some("proc/self".to_owned()),
            ..Command::default()
        };
        let account = Account::of_command(None).unwrap();
        let directory = directory_of(&command, &account).unwrap();
        assert_eq!(directory, Path::new("/proc/self"));
    }

    #[test]
    fn the_host_can_change_every_variable() {
        let account = Account {
            name: "web".to_owned(),
            user: 1000,
            group: 100,
            groups: vec![100],
            home: "/home/web".to_owned(),
        };
        let command = Command {
            environment: [("HOME".to_owned(), "/tmp".to_owned())].into(),
            ..Command::default()
        };
        let environment = environment_of(&command, &account, &BTreeMap::new());
        assert_eq!(environment["HOME"], "/tmp");
        assert_eq!(environment["USER"], "web");
        assert_eq!(environment["PATH"], DEFAULT_PATH);
        assert_eq!(environment.len(), 4);
        // The variables of an image apply to all commands, except those of the user.
        let inherited = ["PATH", "HOME", "LANG"].map(|name| (name.to_owned(), "image".to_owned()));
        let command = Command::default();
        let environment = environment_of(&command, &account, &inherited.into());
        assert_eq!(environment["HOME"], "/home/web");
        assert_eq!(environment["PATH"], "image");
        assert_eq!(environment["LANG"], "image");
    }
}
