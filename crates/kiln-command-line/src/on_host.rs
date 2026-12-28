//! `kiln --host HOST COMMAND`: any command, executed on another host.
//!
//! The process becomes `ssh`, which runs the same command there. The command therefore has its
//! normal input, output, terminal and exit code, and all of its paths are those of the host.
//!
//! The command is not parsed here, because Kiln on the host can have another version, and because
//! some commands do not exist on this system. `--host` precedes the command, so that it cannot be
//! confused with an option of the command or of a program in a guest.

use std::env;
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::os::unix::process::CommandExt;

use clap::builder::StyledStr;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Parser, Subcommand};
use kiln_error_codes::ErrorCode;
use kiln_ssh_hosts::{Host, StandardFiles};
use log::LevelFilter;

use crate::diagnostics::{self, LogFormat};
use crate::failure::Failure;
use crate::{Arguments, host_vm};

/// The commands that exist only on Linux.
#[cfg(any(not(target_os = "linux"), test))]
const LINUX_COMMANDS: &[&str] = &[
    "create", "disk", "doctor", "expose", "fork", "image", "jail", "migrate", "network", "relay",
    "run", "serve",
];

/// The arguments of `kiln` with `--host`.
#[derive(Debug, Parser)]
#[command(
    name = "kiln",
    disable_help_flag = true,
    disable_help_subcommand = true
)]
pub(crate) struct OnHost {
    /// The name of the host.
    #[arg(long, value_name = "HOST")]
    host: String,
    /// The log level on the host.
    #[arg(
        long = "log",
        env = "KILN_LOG",
        default_value = "warn",
        value_name = "LEVEL"
    )]
    log_level: LevelFilter,
    /// The format of the log on the host, and of failures here.
    #[arg(
        long,
        env = "KILN_LOG_FORMAT",
        default_value = "text",
        value_name = "FORMAT",
        value_enum
    )]
    log_format: LogFormat,
    /// The command.
    #[command(subcommand)]
    command: AnyCommand,
}

/// Any command with its arguments.
#[derive(Debug, Subcommand)]
enum AnyCommand {
    /// The words of the command.
    #[command(external_subcommand)]
    Words(Vec<OsString>),
}

impl OnHost {
    /// Returns the command of this process for another host, if `--host` precedes it. Ends the
    /// process if the arguments are invalid.
    pub(crate) fn of_process() -> Option<Self> {
        names_host(env::args_os()).then(Self::parse)
    }

    /// Returns the log level and the format of the log.
    pub(crate) fn log(&self) -> (LevelFilter, LogFormat) {
        (self.log_level, self.log_format)
    }

    /// Runs the command. Returns only if this fails.
    pub(crate) fn run(self) -> Failure {
        let AnyCommand::Words(words) = self.command;
        match host_vm::host(&self.host) {
            Ok(host) => replace_process(&host, words),
            Err(failure) => failure,
        }
    }
}

/// Replaces this process with `ssh`, which runs `kiln` with these arguments on a host. The messages
/// there have the level and the format of those of this process. Returns only if this fails.
pub(crate) fn replace_process(
    host: &Host,
    arguments: impl IntoIterator<Item = impl Into<OsString>>,
) -> Failure {
    let level = log::max_level().as_str().to_ascii_lowercase();
    let format = diagnostics::format().as_str();
    let options = ["--log", &level, "--log-format", format].map(OsString::from);
    let arguments = options
        .into_iter()
        .chain(arguments.into_iter().map(Into::into));
    let is_terminal =
        io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal();
    // With a terminal on the host, all output arrives as one stream.
    let files = if is_terminal {
        StandardFiles::Terminal
    } else {
        StandardFiles::Separate
    };
    let error = host.command(files, arguments).exec();
    Failure {
        code: ErrorCode::HostNotReached,
        detail: format!("cannot run `ssh`: {error}"),
        fix: Some("install the OpenSSH client".to_owned()),
    }
}

/// Returns whether `--host` precedes the command. The help and the version are those of this
/// program.
fn names_host(arguments: impl IntoIterator<Item = OsString>) -> bool {
    let mut arguments = arguments.into_iter().skip(1);
    let mut is_named = false;
    while let Some(argument) = arguments.next() {
        let text = argument.to_str().unwrap_or_default();
        let (option, value) = match text.split_once('=') {
            Some((option, value)) => (option, Some(value)),
            None => (text, None),
        };
        match option {
            "--host" => is_named = true,
            "--log" | "--log-format" => {}
            "-h" | "--help" | "-V" | "--version" => return false,
            _ => break,
        }
        if value.is_none() {
            arguments.next();
        }
    }
    is_named
}

/// Parses the arguments of this process for this host. Ends the process if they are invalid, and
/// explains the use of `--host` if it could be the solution.
pub(crate) fn parse_local() -> Arguments {
    Arguments::try_parse().unwrap_or_else(|error| with_advice(error).exit())
}

/// Adds the use of `--host` to an error.
fn with_advice(mut error: clap::Error) -> clap::Error {
    let advice = advice_for(&error);
    if let Some(advice) = advice {
        let advice = ContextValue::StyledStrs(vec![StyledStr::from(advice)]);
        error.insert(ContextKind::Suggested, advice);
    }
    error
}

/// Returns the advice for an error, if there is any.
fn advice_for(error: &clap::Error) -> Option<String> {
    let text = |kind| match error.get(kind) {
        Some(ContextValue::String(text)) => Some(text.as_str()),
        _ => None,
    };
    match error.kind() {
        ErrorKind::UnknownArgument if is_host_option(text(ContextKind::InvalidArg)?) => {
            Some("`--host` precedes the command, as in `kiln --host fra1 ps`".to_owned())
        }
        #[cfg(not(target_os = "linux"))]
        ErrorKind::InvalidSubcommand => {
            let command = text(ContextKind::InvalidSubcommand)?;
            LINUX_COMMANDS.contains(&command).then(|| {
                format!(
                    "`kiln {command}` exists only on Linux. `kiln --host HOST {command}` runs it on \
                     a host of `kiln host ls`"
                )
            })
        }
        _ => None,
    }
}

/// Returns whether an unknown argument is `--host`, with or without a value.
fn is_host_option(argument: &str) -> bool {
    argument.split(['=', ' ']).next() == Some("--host")
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    /// Returns whether the words after `kiln` select another host.
    fn is_forwarded(words: &[&str]) -> bool {
        let words = [&["kiln"], words].concat();
        names_host(words.into_iter().map(OsString::from))
    }

    #[test]
    fn only_an_option_before_the_command_selects_a_host() {
        for words in [
            &["--host", "fra1", "ps"][..],
            &["--host=fra1", "ps"],
            &["--log", "debug", "--host", "fra1", "ps"],
            &["--log-format=json", "--host", "fra1", "ps"],
            &["--host", "fra1"],
        ] {
            assert!(is_forwarded(words), "{words:?}");
        }
        for words in [
            &[][..],
            &["ps", "--host", "fra1"],
            &["--log", "--host", "ps"],
            &["exec", "web", "--", "curl", "--host", "a"],
            &["--host", "fra1", "--help"],
            &["--version", "--host", "fra1"],
        ] {
            assert!(!is_forwarded(words), "{words:?}");
        }
    }

    #[test]
    fn the_command_is_not_interpreted() {
        let words = [
            "kiln",
            "--host",
            "fra1",
            "run",
            "--host",
            "x",
            "--log=info",
            "--",
            "-h",
        ];
        let parsed = OnHost::try_parse_from(words).unwrap();
        let AnyCommand::Words(command) = parsed.command;
        assert_eq!(parsed.host, "fra1");
        assert_eq!(command, words[3..]);
        OnHost::try_parse_from(["kiln", "--host", "fra1"]).unwrap_err();
    }

    #[test]
    fn a_misplaced_option_is_explained() {
        let error = Arguments::try_parse_from(["kiln", "stop", "--host", "fra1", "web"]);
        let text = with_advice(error.unwrap_err()).to_string();
        assert!(text.contains("kiln --host fra1 ps"), "{text}");
        let error = Arguments::try_parse_from(["kiln", "stop", "--hots", "web"]);
        let text = with_advice(error.unwrap_err()).to_string();
        assert!(!text.contains("precedes"), "{text}");
    }

    #[test]
    fn the_linux_commands_exist_only_on_linux() {
        let definition = Arguments::command();
        for name in LINUX_COMMANDS {
            let exists = definition.find_subcommand(name).is_some();
            assert_eq!(exists, cfg!(target_os = "linux"), "{name}");
        }
        if cfg!(not(target_os = "linux")) {
            let error = Arguments::try_parse_from(["kiln", "run", "alpine"]);
            let text = with_advice(error.unwrap_err()).to_string();
            assert!(text.contains("kiln --host HOST run"), "{text}");
        }
    }
}
