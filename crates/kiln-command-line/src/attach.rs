//! `kiln attach`: the program of a VM from a container image, on this terminal.
//!
//! The program is already running, and the console log contains its earlier output. The guest agent
//! sends a copy of the new output over vsock, and receives the input. Detaching closes this
//! connection, and has no effect on the program.

use std::io::{self, IsTerminal, Write};
use std::time::Duration;

use clap::Args;
use kiln_error_codes::ErrorCode;
use kiln_sdk::{AgentError, AttachedProgram, Reason};

use crate::Error;
use crate::diagnostics::tell;
use crate::exec::session::{End, Input, OnInputEnd, OnSignal, Session};
use crate::exec::{distinguished, result_of};
use crate::failure::{Failure, host_failure};
use crate::named_vm::NamedVm;
use crate::signals::EndSignals;
use crate::terminal::{self, Terminal};

/// The time limit for the agent, which listens early during the boot of the guest.
const AGENT_TIMEOUT: Duration = Duration::from_secs(10);

/// The time between the end of a connection and that of a guest that has stopped.
const SETTLING_TIME: Duration = Duration::from_secs(1);

/// The arguments of `kiln attach`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln run --detach --name web nginx && kiln attach web
  kiln run --detach -it --name shell alpine && kiln attach shell

The VM must be from a container image. The command prints the new output of its program, and `kiln
logs` prints the earlier output. When the program ends, the exit code is that of the program, or 128
plus the signal number if a signal terminated it. Exit code 125 means that Kiln itself failed.

The program receives input if the VM was created with `--interactive` or `--terminal`. With a
terminal, all keys go to the program except Ctrl-], which detaches. Press Enter if the screen stays
empty. Without a terminal, Ctrl-C detaches. The program continues in both cases, and also after the
end of the input. The exit code is then 0.

One client can be attached at a time. A client that reads no output for 5 s is detached, so that it
does not stop the program.")]
pub(crate) struct Attach {
    /// Do not forward standard input to the program.
    #[arg(long)]
    no_input: bool,
    /// Name of the VM, a unique prefix of it, or the URL of a remote VM.
    #[arg(value_name = "VM")]
    name: String,
}

impl Attach {
    /// Attaches to the program until one side ends. Ends with the exit code of the program.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        self.attach(output).map_err(distinguished)
    }

    /// Transfers input and output until one side ends.
    fn attach(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        let label = vm.label();
        let spec = vm.vm()?.spec;
        // The agent of such a VM is its init process, which is in the initramfs.
        if spec.boot.initramfs.is_none() || spec.vsock.is_none() {
            return Err(not_from_image(label).into());
        }
        let size = io::stdout().is_terminal().then(terminal::size);
        let agent = vm.agent(AGENT_TIMEOUT)?;
        let (program, command) = agent
            .attach_running(size)
            .map_err(|error| not_attached(label, error))?;
        // From now on, a signal does not end this process before the terminal is restored.
        let signals =
            EndSignals::block().map_err(|error| host_failure("to receive signals", &error))?;
        let input = input_for(program, self.no_input, io::stdin().is_terminal());
        let terminal = open_terminal(label, input)?;
        let session = Session::new(command, input, OnInputEnd::Ignore, signals, OnSignal::End)?;
        let end = session.run(output)?;
        drop(terminal);
        match end {
            End::Command(ending) => result_of(ending),
            End::Failure(error) => after_lost_connection(&vm, error),
            End::User => {
                tell(format_args!("detached from the program of `{label}`"));
                Ok(())
            }
        }
    }
}

/// Returns the source of the input for a program.
fn input_for(program: AttachedProgram, has_no_input: bool, is_terminal: bool) -> Input {
    if has_no_input || !program.accepts_input {
        Input::None
    } else if program.has_terminal && is_terminal {
        Input::Keys
    } else {
        Input::Bytes
    }
}

/// Tells the user how to detach, and prepares the terminal if the program receives its keys. The
/// previous mode is restored on drop.
fn open_terminal(label: &str, input: Input) -> Result<Option<Terminal>, Failure> {
    let notice = |what, key| format!("attached to {what} of `{label}`; press {key} to detach");
    match input {
        Input::Keys => Terminal::open(Some(&notice("the program", "Ctrl-]"))).map(Some),
        Input::Bytes | Input::None => {
            if io::stdin().is_terminal() {
                let what = match input {
                    Input::None => "the output",
                    Input::Bytes | Input::Keys => "the program",
                };
                tell(format_args!("{}", notice(what, "Ctrl-C")));
            }
            Ok(None)
        }
    }
}

/// Returns the result after the connection has failed. The cause can be the end of the guest, whose
/// program may have reported its exit code to the host.
fn after_lost_connection(vm: &NamedVm, error: AgentError) -> Result<(), Error> {
    let label = vm.label();
    if !vm.has_stopped_within(SETTLING_TIME) {
        return Err(Error::Failure(Failure {
            fix: Some(format!(
                "attach again with `kiln attach {label}`: the program continues"
            )),
            ..error.into()
        }));
    }
    let stop = vm.vm().ok().and_then(|vm| vm.stop);
    match stop.and_then(|stop| stop.exit_code) {
        Some(0) => Ok(()),
        Some(code) => Err(Error::Exited(code)),
        None => Err(Error::Failure(Failure {
            code: ErrorCode::ProgramNotStarted,
            detail: format!("`{label}` stopped before its program ended"),
            fix: None,
        })),
    }
}

/// Returns the failure for a request that the guest has not accepted.
fn not_attached(label: &str, error: AgentError) -> Failure {
    let follow = format!("follow the output with `kiln logs --follow {label}`");
    match &error {
        AgentError::Refused(refusal) if refusal.reason == Reason::NoProgram => {
            not_from_image(label)
        }
        AgentError::Refused(refusal) if refusal.reason == Reason::Busy => Failure {
            code: ErrorCode::AgentRefused,
            detail: format!("another client is attached to the program of `{label}`"),
            fix: Some(format!("detach the other client, or {follow}")),
        },
        AgentError::TooOld { .. } => Failure {
            fix: Some(format!(
                "create the VM again with this version of Kiln, or {follow}"
            )),
            ..error.into()
        },
        _ => error.into(),
    }
}

/// Returns the failure for a VM without a program to attach to.
fn not_from_image(label: &str) -> Failure {
    Failure {
        code: ErrorCode::AgentRefused,
        detail: format!("`{label}` was not started from a container image, so it has no program"),
        fix: Some(format!("attach to its console with `kiln console {label}`")),
    }
}

#[cfg(test)]
mod tests {
    use kiln_sdk::AgentRefusal;

    use super::*;

    #[test]
    fn the_program_determines_the_source_of_its_input() {
        let program = |has_terminal, accepts_input| AttachedProgram {
            has_terminal,
            accepts_input,
        };
        assert_eq!(input_for(program(true, true), false, true), Input::Keys);
        // Without a terminal on this side, no byte has a special meaning.
        assert_eq!(input_for(program(true, true), false, false), Input::Bytes);
        assert_eq!(input_for(program(false, true), false, true), Input::Bytes);
        assert_eq!(input_for(program(true, false), false, true), Input::None);
        assert_eq!(input_for(program(true, true), true, true), Input::None);
    }

    #[test]
    fn a_refusal_names_the_alternative() {
        let refused = |reason| {
            let message = "\u{1b}[31m".to_owned();
            not_attached("web", AgentError::Refused(AgentRefusal { reason, message }))
        };
        let failure = refused(Reason::NoProgram);
        assert_eq!(failure.code, ErrorCode::AgentRefused);
        assert!(failure.fix.unwrap().contains("kiln console web"));
        let failure = refused(Reason::Busy);
        assert!(failure.fix.unwrap().contains("kiln logs --follow web"));
        // Other messages are from the guest.
        assert!(!refused(Reason::Failed).detail.contains('\u{1b}'));
        let too_old = AgentError::TooOld {
            operation: "attaching",
            version: "1.1",
        };
        assert_eq!(not_attached("web", too_old).code, ErrorCode::AgentTooOld);
    }
}
