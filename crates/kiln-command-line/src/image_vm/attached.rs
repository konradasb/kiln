//! A VM from a container image in the foreground.
//!
//! The VM has a process of its own, like a background VM. This process attaches to the program over
//! vsock, so the program has separate streams for its output and its errors, or a terminal with the
//! size of the user's one. The serial console could provide neither. When the program ends, the VM
//! is removed.

use std::fs;
use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_sdk::{AgentError, AgentRefusal, Reason, RunningCommand, TerminalSize, VsockError};

use super::ImageVm;
use crate::Error;
use crate::background::BackgroundVm;
use crate::command_trace::CommandTrace;
use crate::diagnostics::tell;
use crate::exec::session::{End, OnSignal, Session};
use crate::exec::{NOT_EXECUTED, Streams, result_of};
use crate::failure::{Failure, host_failure};
use crate::named_vm::NamedVm;
use crate::signals::EndSignals;
use crate::terminal_text::escape;

/// The time for the guest to boot until its agent listens. It is long enough for nested
/// virtualization on an overloaded host.
const BOOT_TIMEOUT: Duration = Duration::from_secs(60);

/// The time limit of one attempt to reach the agent. Between two attempts, the state of the VM and
/// the signals are checked.
const ATTEMPT_TIMEOUT: Duration = Duration::from_millis(250);

/// The time for the guest to power off after the end of its program. It then unmounts its disks.
const POWER_OFF_TIMEOUT: Duration = Duration::from_secs(10);

/// The time between the end of a connection and that of a guest that has failed.
const SETTLING_TIME: Duration = Duration::from_secs(1);

/// The interval between two checks whether the guest has stopped.
const INTERVAL: Duration = Duration::from_millis(1);

/// The exit code if the user has killed the VM: 128 plus the number of `SIGKILL`.
const KILLED: u8 = 137;

/// The exit code if the program does not exist, as in Docker.
const NOT_FOUND: u8 = 127;

/// The exit code if the program cannot be executed, as in Docker.
const NOT_EXECUTABLE: u8 = 126;

/// The maximum amount of the console log in an error message, in bytes.
const MAX_LAST_WORDS: usize = 2048;

/// Removes a VM on drop.
#[derive(Debug)]
struct RemovedOnDrop(NamedVm);

impl Drop for RemovedOnDrop {
    fn drop(&mut self) {
        if let Err(failure) = self.0.remove() {
            log::warn!("cannot remove the VM: {}", failure.detail);
        }
    }
}

/// Runs a VM until its program ends, and returns its exit code. The trace of the command ends when
/// the program starts.
pub(crate) fn run_attached(
    vm: ImageVm,
    streams: Streams,
    output: &mut dyn Write,
    trace: &mut CommandTrace,
) -> Result<(), Error> {
    // From now on, a signal does not end this process before the VM is removed.
    let signals =
        EndSignals::block().map_err(|error| host_failure("to receive signals", &error))?;
    let data = vm.data()?;
    let vm = RemovedOnDrop(NamedVm::Background(vm.create()?));
    vm.0.start()?;
    // The process of the VM has opened them. If this process is killed, no file remains.
    data.remove()?;
    let Some(command) = attach(&vm.0, streams.terminal_size(), &signals)? else {
        return Err(killed());
    };
    trace.end();
    let end = {
        let _terminal = streams.open_terminal()?;
        Session::new(command, streams.input, signals, OnSignal::Forward)?.run(output)?
    };
    match end {
        End::Command(ending) => {
            // The disks and shared directories of the user are complete afterwards.
            if !has_stopped_within(&vm.0, POWER_OFF_TIMEOUT) {
                tell(format_args!(
                    "warning: the guest has not powered off, and was killed"
                ));
            }
            result_of(ending)
        }
        End::Failure(AgentError::Refused(refusal)) => Err(not_started(&refusal)),
        End::Failure(error) => Err(connection_lost(&vm.0, error).into()),
        End::User => Err(killed()),
    }
}

/// Attaches to the program as soon as the guest is ready. Returns `None` if a signal arrives first.
fn attach(
    vm: &NamedVm,
    terminal: Option<TerminalSize>,
    signals: &EndSignals,
) -> Result<Option<RunningCommand>, Failure> {
    let started = Instant::now();
    let agent = vm.agent(ATTEMPT_TIMEOUT)?;
    loop {
        if signals.next().is_some() {
            return Ok(None);
        }
        let error = match agent.attach(terminal) {
            Ok(command) => return Ok(Some(command)),
            Err(error) => error,
        };
        if vm.has_stopped() {
            return Err(guest_failed(
                vm,
                "the guest stopped before its program started",
            ));
        }
        let is_waiting = matches!(
            error,
            AgentError::NotReached(VsockError::Refused { .. } | VsockError::TimedOut)
        );
        if !is_waiting {
            return Err(connection_lost(vm, error));
        }
        if started.elapsed() > BOOT_TIMEOUT {
            let seconds = BOOT_TIMEOUT.as_secs();
            let problem = format!("the guest was not ready to start its program after {seconds} s");
            return Err(guest_failed(vm, &problem));
        }
    }
}

/// Returns the end of a command whose VM was killed by the user.
fn killed() -> Error {
    tell(format_args!("the VM was killed"));
    Error::Exited(KILLED)
}

/// Returns the error for a program that the guest could not start.
fn not_started(refusal: &AgentRefusal) -> Error {
    let exit_code = match refusal.reason {
        Reason::NotFound => NOT_FOUND,
        Reason::NotPermitted => NOT_EXECUTABLE,
        _ => NOT_EXECUTED,
    };
    Error::NotExecuted {
        failure: Failure {
            code: ErrorCode::ProgramNotStarted,
            detail: escape(&refusal.message),
            fix: None,
        },
        exit_code,
    }
}

/// Returns the failure for a broken connection. The guest may be the cause, and then stops at the same
/// time.
fn connection_lost(vm: &NamedVm, error: AgentError) -> Failure {
    if has_stopped_within(vm, SETTLING_TIME) {
        return guest_failed(vm, "the guest stopped before its program ended");
    }
    error.into()
}

/// Returns whether the guest stops within this time.
fn has_stopped_within(vm: &NamedVm, timeout: Duration) -> bool {
    let started = Instant::now();
    while !vm.has_stopped() {
        if started.elapsed() > timeout {
            return false;
        }
        thread::sleep(INTERVAL);
    }
    true
}

/// Returns the failure for a guest that failed. Its console contains the cause.
fn guest_failed(vm: &NamedVm, problem: &str) -> Failure {
    let console = match vm {
        NamedVm::Background(vm) => last_words(vm),
        NamedVm::Remote(_) => String::new(),
    };
    Failure {
        code: ErrorCode::ProgramNotStarted,
        detail: if console.is_empty() {
            problem.to_owned()
        } else {
            format!("{problem}: {console}")
        },
        fix: None,
    }
}

/// Returns the end of the console log of a VM.
fn last_words(vm: &BackgroundVm) -> String {
    let log = fs::read(vm.directory().console_log()).unwrap_or_default();
    let start = log.len().saturating_sub(MAX_LAST_WORDS);
    let text = String::from_utf8_lossy(log.get(start..).unwrap_or_default());
    let lines: Vec<_> = text.trim().lines().map(escape).collect();
    lines.join("\n")
}
