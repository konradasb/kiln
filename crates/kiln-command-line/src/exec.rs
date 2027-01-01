//! `kiln exec`: runs a command in a guest.

pub(crate) mod session;

use std::collections::BTreeMap;
use std::env;
use std::io::{self, ErrorKind, IsTerminal};
use std::time::Duration;

use clap::{Args, ValueEnum};
use kiln_sdk::{Ending, GuestCommand, TerminalSize};

use crate::Error;
use crate::diagnostics::tell_in_time;
use crate::failure::{Failure, host_failure};
use crate::named_vm::NamedVm;
use crate::signals::EndSignals;
use crate::terminal::{self, Terminal};
use session::{End, Input, OnInputEnd, OnSignal, Session};

/// The environment variable for the type of the terminal.
const TERMINAL_KIND: &str = "TERM";

/// The arguments of `kiln exec`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln exec web -- uname -r
  kiln exec web -- sh                          # a shell, if this is a terminal
  kiln exec --user www --env MODE=test web -- ./check --all
  kiln exec web -- tar -c /etc > etc.tar
  kiln exec https://10.0.0.2:7443 -- uptime    # a remote VM, exposed by `kiln expose`

The guest must run `kiln-agent`, and the VM needs a vsock device (`--vsock cid=3`). Kiln waits for
the agent, so `kiln exec` can directly follow `kiln run --detach`.

The exit code is that of the command, or 128 plus the signal number if a signal terminated the
command. Exit code 125 means that Kiln itself failed. If `kiln exec` is terminated, for example by
Ctrl-C, the command is terminated too. With a terminal, all keys go to the command except Ctrl-],
which terminates it.")]
pub(crate) struct Exec {
    /// Guest user that runs the command: a name or an ID, optionally with a group, such as
    /// `1000:1000` [default: root].
    #[arg(short, long, value_name = "USER[:GROUP]")]
    user: Option<String>,
    /// Working directory in the guest [default: the user's home directory].
    #[arg(short, long, value_name = "PATH")]
    directory: Option<String>,
    /// Set an environment variable. Can be repeated.
    #[arg(short, long = "env", value_name = "NAME=VALUE", value_parser = parse_variable)]
    environment: Vec<(String, String)>,
    /// Allocate a terminal in the guest. `auto` does so if standard input and output are a
    /// terminal.
    #[arg(short, long, value_enum, value_name = "WHEN", default_value_t)]
    terminal: WhenTerminal,
    /// Do not forward standard input to the command.
    #[arg(short, long)]
    no_input: bool,
    /// Time to wait for the guest agent, in seconds.
    #[arg(long, value_name = "SECONDS", default_value_t = 10)]
    wait: u32,
    /// Name of the VM, a unique prefix of it, its URL, or the path of its API socket.
    #[arg(value_name = "VM")]
    name: String,
    /// Program and its arguments. They are not interpreted by a shell.
    #[arg(value_name = "COMMAND", required = true, last = true)]
    command: Vec<String>,
}

/// The choice whether a command receives a terminal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub(crate) enum WhenTerminal {
    /// If standard input and output are a terminal.
    #[default]
    Auto,
    /// Always.
    Always,
    /// Never.
    Never,
}

/// The connection of a command to the standard files of this process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Streams {
    /// Whether the command has a terminal.
    pub(crate) has_terminal: bool,
    /// The source of its input.
    pub(crate) input: Input,
}

impl Streams {
    /// Returns the connection for the choice of the user and the standard files of this process.
    pub(crate) fn new(terminal: WhenTerminal, has_no_input: bool) -> Self {
        let has_terminal = match terminal {
            WhenTerminal::Auto => {
                !has_no_input && io::stdin().is_terminal() && io::stdout().is_terminal()
            }
            WhenTerminal::Always => true,
            WhenTerminal::Never => false,
        };
        let input = if has_no_input {
            Input::None
        } else if has_terminal && io::stdin().is_terminal() {
            Input::Keys
        } else {
            Input::Bytes
        };
        Self {
            has_terminal,
            input,
        }
    }

    /// Returns the size of the terminal for the command, if it has one.
    pub(crate) fn terminal_size(self) -> Option<TerminalSize> {
        self.has_terminal.then(terminal::size)
    }

    /// Prepares the terminal of the user, if the command receives its keys. The previous mode is
    /// restored on drop.
    pub(crate) fn open_terminal(self) -> Result<Option<Terminal>, Failure> {
        let terminal = (self.input == Input::Keys).then(|| Terminal::open(None));
        terminal.transpose()
    }
}

/// Parses `NAME=VALUE`.
fn parse_variable(text: &str) -> Result<(String, String), String> {
    let variable = text.split_once('=').filter(|(name, _)| !name.is_empty());
    let (name, value) = variable.ok_or("expected `NAME=VALUE`")?;
    Ok((name.to_owned(), value.to_owned()))
}

impl Exec {
    /// Runs the command, and ends with its exit code.
    pub(crate) fn run(&self) -> Result<(), Error> {
        let end = self.execute().map_err(distinguished)?;
        match end {
            End::Command(ending) => result_of(ending),
            End::Failure(error) => Err(distinguished(Failure::from(error).into())),
            End::User => {
                tell_in_time(format_args!("the command was killed"));
                Err(Error::Exited(NOT_EXECUTED))
            }
        }
    }

    /// Transfers input and output until the command ends.
    fn execute(&self) -> Result<End, Error> {
        let vm = NamedVm::find(&self.name)?;
        let agent = vm.agent(Duration::from_secs(self.wait.into()))?;
        let streams = Streams::new(self.terminal, self.no_input);
        let command = agent
            .start(&self.guest_command(streams))
            .map_err(Failure::from)?;
        // From now on, a signal does not end this process before the terminal is restored.
        let signals = EndSignals::block();
        let signals = signals.map_err(|error| host_failure("to receive signals", &error))?;
        let _terminal = streams.open_terminal()?;
        Session::new(
            command,
            streams.input,
            OnInputEnd::Forward,
            signals,
            OnSignal::End,
        )?
        .run()
    }

    /// Returns the command in the format of the guest agent.
    fn guest_command(&self, streams: Streams) -> GuestCommand {
        let mut words = self.command.iter().cloned();
        let mut environment = BTreeMap::new();
        if let (true, Ok(kind)) = (streams.has_terminal, env::var(TERMINAL_KIND)) {
            environment.insert(TERMINAL_KIND.to_owned(), kind);
        }
        environment.extend(self.environment.iter().cloned());
        GuestCommand {
            program: words.next().unwrap_or_default(),
            arguments: words.collect(),
            environment,
            directory: self.directory.clone(),
            user: self.user.clone(),
            terminal: streams.terminal_size(),
        }
    }
}

/// Returns the result of `kiln` for the end of a command in a guest.
pub(crate) fn result_of(ending: Ending) -> Result<(), Error> {
    Err(Error::Exited(match ending {
        Ending::Exited(0) => return Ok(()),
        Ending::Exited(code) => code,
        Ending::Signalled(signal) => 128_u8.saturating_add(signal),
        // The guest agent is newer than this version of Kiln.
        _ => NOT_EXECUTED,
    }))
}

/// Changes the exit code of a failure of Kiln, which could otherwise be that of the command.
pub(crate) fn distinguished(error: Error) -> Error {
    let failure = match error {
        Error::Failure(failure) => failure,
        // The end of the reader is no failure.
        Error::Output(error) if error.kind() != ErrorKind::BrokenPipe => {
            host_failure("to write the output", &error)
        }
        other => return other,
    };
    Error::NotExecuted {
        failure,
        exit_code: NOT_EXECUTED,
    }
}

/// The exit code for a failure of Kiln itself, if a command in a guest determines the exit code
/// otherwise.
pub(crate) const NOT_EXECUTED: u8 = 125;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_failure_of_kiln_has_its_own_exit_code() {
        let output = |kind: ErrorKind| distinguished(Error::Output(kind.into()));
        for error in [
            output(ErrorKind::StorageFull),
            distinguished(host_failure("to start a thread", &ErrorKind::OutOfMemory.into()).into()),
        ] {
            assert!(
                matches!(error, Error::NotExecuted { exit_code: 125, .. }),
                "{error:?}"
            );
        }
        assert!(matches!(output(ErrorKind::BrokenPipe), Error::Output(_)));
        let exited = distinguished(Error::Exited(1));
        assert!(matches!(exited, Error::Exited(1)));
    }

    #[test]
    fn a_variable_requires_a_name() {
        let variable = |text| parse_variable(text).map(|(name, value)| format!("{name}:{value}"));
        assert_eq!(variable("A=b=c"), Ok("A:b=c".to_owned()));
        assert_eq!(variable("A="), Ok("A:".to_owned()));
        for wrong in ["A", "=b", ""] {
            variable(wrong).unwrap_err();
        }
    }
}
