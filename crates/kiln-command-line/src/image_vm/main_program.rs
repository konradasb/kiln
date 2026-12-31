//! The program of a guest: the configuration of its image with the changes of the user.
//!
//! The rules are those of `docker run`. The text of an image is untrusted. It reaches the guest
//! only as JSON in the initramfs, and never a shell or the command line of the kernel.

use std::collections::BTreeMap;
use std::env::{self, VarError};
use std::str::FromStr;

use clap::Args;
use kiln_agent_protocol::MainProgram;
use kiln_error_codes::ErrorCode;
use kiln_oci_image::ImageConfiguration;
use nix::sys::signal::Signal;

use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::signals::number_of;
use crate::terminal_text::escape;

/// The environment variable for the type of the terminal.
const TERMINAL_KIND: &str = "TERM";

/// The flags that change the program of an image.
#[derive(Debug, Default, Args)]
pub(super) struct ProgramFlags {
    /// Set an environment variable. Without a value, the guest receives the value of this process.
    /// Can be repeated.
    #[arg(
        short,
        long = "env",
        value_name = "NAME[=VALUE]",
        value_parser = parse_variable,
        requires = "image"
    )]
    environment: Vec<Variable>,
    /// User that runs the program: a name or an ID, optionally with a group, such as `1000:1000`
    /// [default: the user of the image].
    #[arg(short, long, value_name = "USER[:GROUP]", requires = "image")]
    user: Option<String>,
    /// Working directory in the guest [default: that of the image].
    #[arg(short, long, value_name = "PATH", requires = "image")]
    workdir: Option<String>,
    /// Program that receives the command as its arguments, instead of the entrypoint of the image.
    /// The command of the image is then not used. An empty value removes the entrypoint.
    #[arg(long, value_name = "PROGRAM", requires = "image")]
    entrypoint: Option<String>,
    /// Signal that requests the end of the program, by name or number [default: that of the image,
    /// or SIGTERM].
    #[arg(long, value_name = "SIGNAL", value_parser = parse_signal, requires = "image")]
    stop_signal: Option<Signal>,
}

/// An environment variable from a flag.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Variable {
    /// The name.
    name: String,
    /// The value, or `None` if this process has no such variable.
    value: Option<String>,
}

/// Parses `NAME=VALUE`, or `NAME` for a variable of this process.
fn parse_variable(text: &str) -> Result<Variable, String> {
    let (name, value) = match text.split_once('=') {
        Some((name, value)) => (name, Some(value.to_owned())),
        None => (text, inherited(env::var(text))?),
    };
    if name.is_empty() {
        return Err("expected `NAME=VALUE`".to_owned());
    }
    Ok(Variable {
        name: name.to_owned(),
        value,
    })
}

/// Returns the value of a variable of this process, if there is one.
fn inherited(value: Result<String, VarError>) -> Result<Option<String>, String> {
    match value {
        Ok(value) => Ok(Some(value)),
        Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(_)) => Err("the value of this variable is not UTF-8".to_owned()),
    }
}

/// Parses a signal: `SIGTERM`, `TERM` or `15`.
fn parse_signal(text: &str) -> Result<Signal, String> {
    let signal = match text.parse::<i32>() {
        Ok(number) => Signal::try_from(number),
        Err(_) if text.starts_with("SIG") => Signal::from_str(text),
        Err(_) => Signal::from_str(&format!("SIG{text}")),
    };
    signal.map_err(|_| "expected a signal such as `SIGTERM` or `15`".to_owned())
}

impl ProgramFlags {
    /// Returns the program of an image with the changes of these flags. `command` replaces the
    /// command of the image, unless it is empty.
    pub(super) fn apply_to(
        &self,
        image: &ImageConfiguration,
        command: &[String],
    ) -> Result<MainProgram, Failure> {
        let (mut words, usual) = match self.entrypoint.as_deref() {
            None => (image.entrypoint.clone(), &image.command[..]),
            Some("") => (Vec::new(), &[][..]),
            Some(program) => (vec![program.to_owned()], &[][..]),
        };
        words.extend_from_slice(if command.is_empty() { usual } else { command });
        if words.is_empty() {
            return Err(Failure {
                code: ErrorCode::ContainerImageNotUsable,
                detail: "the image does not specify a program".to_owned(),
                fix: Some(
                    "add the program and its arguments after the name of the image".to_owned(),
                ),
            });
        }
        let user = self.user.clone().unwrap_or_else(|| image.user.clone());
        let directory = self.workdir.clone();
        let directory = directory.unwrap_or_else(|| image.working_directory.clone());
        Ok(MainProgram {
            command: words,
            environment: self.environment_of(image),
            user: Some(user).filter(|user| !user.is_empty()),
            directory: Some(directory).filter(|directory| !directory.is_empty()),
            stop_signal: self.stop_signal_of(image),
        })
    }

    /// Returns the environment variables: those of the image, and then those of the flags.
    fn environment_of(&self, image: &ImageConfiguration) -> BTreeMap<String, String> {
        let variables = image.environment.iter();
        let variables = variables.filter_map(|variable| variable.split_once('='));
        let mut environment: BTreeMap<_, _> = variables
            .filter(|(name, _)| !name.is_empty())
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        for Variable { name, value } in &self.environment {
            match value {
                Some(value) => environment.insert(name.clone(), value.clone()),
                None => environment.remove(name),
            };
        }
        environment
    }

    /// Returns the number of the signal that requests the end of the program.
    fn stop_signal_of(&self, image: &ImageConfiguration) -> u8 {
        let of_image = || {
            let text = image.stop_signal.as_deref()?;
            let signal = parse_signal(text);
            if signal.is_err() {
                // Real-time signals are for `systemd`, which works only as the init process.
                tell(format_args!(
                    "warning: Kiln stops the program with SIGTERM, because it does not support the \
                     stop signal `{}` of the image",
                    escape(text)
                ));
            }
            signal.ok()
        };
        let signal = self.stop_signal.or_else(of_image);
        number_of(signal.unwrap_or(Signal::SIGTERM))
    }
}

/// Adds the type of the terminal of this process to a program with a terminal, unless the image or
/// the user has selected one.
pub(super) fn add_terminal_kind(program: &mut MainProgram) {
    if let Ok(kind) = env::var(TERMINAL_KIND) {
        let environment = &mut program.environment;
        environment.entry(TERMINAL_KIND.to_owned()).or_insert(kind);
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    fn postgres() -> ImageConfiguration {
        ImageConfiguration {
            entrypoint: words("docker-entrypoint.sh"),
            command: words("postgres"),
            environment: words("PATH=/usr/bin LANG=en_US.utf8 INVALID"),
            stop_signal: Some("SIGINT".to_owned()),
            ..ImageConfiguration::default()
        }
    }

    #[test]
    fn a_variable_of_the_host_must_be_text() {
        assert_eq!(inherited(Ok("a".to_owned())), Ok(Some("a".to_owned())));
        assert_eq!(inherited(Err(VarError::NotPresent)), Ok(None));
        let invalid = OsString::from_vec(b"v\xff".to_vec());
        let refused = inherited(Err(VarError::NotUnicode(invalid)));
        assert!(refused.unwrap_err().contains("UTF-8"));
    }

    #[test]
    fn the_command_follows_the_rules_of_docker() {
        let command = |entrypoint: Option<&str>, command| {
            let flags = ProgramFlags {
                entrypoint: entrypoint.map(str::to_owned),
                ..ProgramFlags::default()
            };
            let program = flags.apply_to(&postgres(), &words(command));
            program.map(|program| program.command.join(" "))
        };
        assert_eq!(command(None, "").unwrap(), "docker-entrypoint.sh postgres");
        assert_eq!(
            command(None, "psql -l").unwrap(),
            "docker-entrypoint.sh psql -l"
        );
        assert_eq!(command(Some("sh"), "").unwrap(), "sh");
        assert_eq!(command(Some("sh"), "-c true").unwrap(), "sh -c true");
        assert_eq!(command(Some(""), "psql -l").unwrap(), "psql -l");
        let failure = command(Some(""), "").unwrap_err();
        assert_eq!(failure.code, ErrorCode::ContainerImageNotUsable);
    }

    #[test]
    fn flags_replace_the_configuration_of_the_image() {
        let absent = "KILN_TEST_VARIABLE_WITHOUT_A_VALUE";
        let variables = ["LANG=C", "PASSWORD=a=b", absent];
        let flags = ProgramFlags {
            environment: variables.map(|text| parse_variable(text).unwrap()).into(),
            user: Some("70".to_owned()),
            ..ProgramFlags::default()
        };
        let program = flags.apply_to(&postgres(), &[]).unwrap();
        let expected = [("LANG", "C"), ("PASSWORD", "a=b"), ("PATH", "/usr/bin")];
        let expected = expected.map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(program.environment, expected.into());
        assert_eq!(program.user.as_deref(), Some("70"));
        assert_eq!(program.directory, None);
        assert_eq!(program.stop_signal, 2);
    }

    #[test]
    fn a_signal_has_a_name_or_a_number() {
        for text in ["SIGQUIT", "QUIT", "3"] {
            assert_eq!(parse_signal(text), Ok(Signal::SIGQUIT));
        }
        for text in ["", "SIG", "0", "37", "SIGRTMIN+3", "quit"] {
            parse_signal(text).unwrap_err();
        }
        let image = ImageConfiguration {
            stop_signal: Some("SIGRTMIN+3".to_owned()),
            ..ImageConfiguration::default()
        };
        assert_eq!(ProgramFlags::default().stop_signal_of(&image), 15);
    }
}
