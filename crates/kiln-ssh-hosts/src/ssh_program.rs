//! The `ssh` program of the user, and its options.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Command;

use crate::connection_sharing::control_path;
use crate::remote_command::command_line;
use crate::{Attendance, Destination};

/// The options for all connections. They have priority over the configuration of the user, which
/// determines everything else, including the checks of host keys.
const OPTIONS: &[&str] = &[
    // The host must not use the agent or the display of the user.
    "ForwardAgent=no",
    "ForwardX11=no",
    // These settings are for the sessions that the user starts.
    "ClearAllForwardings=yes",
    "PermitLocalCommand=no",
    "RemoteCommand=none",
    // Without notices, such as the end of a shared connection.
    "LogLevel=ERROR",
    // A connection to a host that does not answer any more ends after 45 s.
    "ServerAliveInterval=15",
    "ServerAliveCountMax=3",
];

/// The options for a connection without a user who could answer a question.
const UNATTENDED_OPTIONS: &[&str] = &["BatchMode=yes", "ConnectTimeout=10"];

/// The time in seconds for which an unused connection stays open.
const IDLE_TIME: &str = "60";

/// The standard files of a command on a host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StandardFiles {
    /// The files are those of the `ssh` process.
    Separate,
    /// The command has a terminal, which represents that of the `ssh` process.
    Terminal,
}

/// The `ssh` program.
#[derive(Clone, Debug)]
pub struct SshProgram {
    /// The program.
    program: PathBuf,
    /// The path of the sockets for shared connections, if connections are shared.
    control_path: Option<String>,
}

impl SshProgram {
    /// Returns the program that the `PATH` of this process selects. Several processes share one
    /// connection to a host, which stays open for 60 s after its last use.
    #[must_use]
    pub fn of_user() -> Self {
        Self {
            control_path: control_path(),
            ..Self::at("ssh")
        }
    }

    /// Returns the program at a path, without shared connections.
    #[must_use]
    pub fn at(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            control_path: None,
        }
    }

    /// Returns the command that runs `kiln` with these arguments on a host.
    pub(crate) fn command(
        &self,
        destination: &Destination,
        attendance: Attendance,
        files: StandardFiles,
        arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Command {
        let mut command = Command::new(&self.program);
        command.args(self.options(attendance, files));
        // Everything after `--` is an operand, whatever its first character is.
        command.arg("--").arg(destination.as_str());
        command.arg(command_line(arguments));
        command
    }

    /// Returns the options.
    fn options(&self, attendance: Attendance, files: StandardFiles) -> Vec<OsString> {
        let mut settings: Vec<_> = OPTIONS.iter().map(|&option| option.to_owned()).collect();
        if let Some(path) = &self.control_path {
            settings.push("ControlMaster=auto".to_owned());
            settings.push(format!("ControlPath={path}"));
            settings.push(format!("ControlPersist={IDLE_TIME}"));
        }
        if attendance == Attendance::Unattended {
            let options = UNATTENDED_OPTIONS.iter();
            settings.extend(options.map(|&option| option.to_owned()));
        }
        let terminal = match files {
            StandardFiles::Separate => "-T",
            StandardFiles::Terminal => "-t",
        };
        let settings = settings
            .into_iter()
            .flat_map(|setting| ["-o".into(), setting.into()]);
        [terminal.into()].into_iter().chain(settings).collect()
    }
}
