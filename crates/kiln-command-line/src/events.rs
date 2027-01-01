//! `kiln events`: the events of a VM.

use std::io::{self, Write};
use std::thread;
use std::time::Duration;

use clap::Args;
use kiln_api::{Change, Event, Stop, VmState};
use kiln_units::ByteSize;

use crate::Error;
use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::output_format::Format;
use crate::terminal_text::{escape, escape_line};

/// The number of attempts to request the state of a VM after the event of its stop.
const MAX_ATTEMPTS: usize = 5;

/// The interval between these attempts.
const INTERVAL: Duration = Duration::from_millis(100);

/// The arguments of `kiln events`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln events web
  kiln events --output json web | jq -r .type

The command first prints all past events of the VM, then follows new ones until the VM stops.")]
pub(crate) struct Events {
    /// Name of the VM, a unique prefix of it, its URL, or the path of its API socket.
    #[arg(value_name = "VM")]
    name: String,
    /// Output format. `json` prints one document per line.
    #[arg(short, long, value_enum, default_value = "table")]
    output: Format,
}

impl Events {
    /// Prints the events.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        // The iterator connects again after a lost connection, and ends with the process of the VM.
        for event in vm.client().events(None)? {
            let event = event.map_err(Failure::from)?;
            match self.output {
                Format::Table => write_line(output, &event)?,
                Format::Json => {
                    let document = serde_json::to_string(&event).map_err(io::Error::from)?;
                    writeln!(output, "{}", escape(&document))?;
                }
            }
            output.flush()?;
            if is_last(&event.change, || vm.current_state()) {
                return Ok(());
            }
        }
        tell(format_args!(
            "warning: `{}` has sent no event of its stop: its process was killed, or its host is \
             not reachable",
            escape_line(vm.label())
        ));
        Ok(())
    }
}

/// Returns whether an event is the last one of a VM. `state` requests the state, and returns `None`
/// if the VM does not respond.
///
/// A VM that has started again in the same process still has the event of its stop. A stopped VM
/// without a response, for example on an overloaded host, sends no further event, so nobody may
/// wait for one.
pub(crate) fn is_last(change: &Change, state: impl Fn() -> Option<VmState>) -> bool {
    if !matches!(change, Change::Stopped { .. }) {
        return false;
    }
    for _ in 0..MAX_ATTEMPTS {
        if let Some(state) = state() {
            return state == VmState::Stopped;
        }
        thread::sleep(INTERVAL);
    }
    true
}

/// Writes an event as text.
fn write_line(output: &mut dyn Write, event: &Event) -> io::Result<()> {
    let what = match &event.change {
        Change::Created => "created".to_owned(),
        Change::Started => "started".to_owned(),
        Change::Paused => "paused".to_owned(),
        Change::Resumed => "resumed".to_owned(),
        Change::MemoryRestored => "all memory is loaded".to_owned(),
        Change::MemoryResized { size } => format!("the memory size of the guest is {size}"),
        Change::VcpusResized { count } => format!("the number of vCPUs is {count}"),
        Change::SnapshotProgress { written, size, .. } => {
            let percent = percentage(*written, *size);
            format!("{percent}% of the snapshot is written")
        }
        Change::DiskAdded { disk } => format!("the disk `{disk}` was added"),
        Change::DiskRemoved { disk } => format!("the guest has released the disk `{disk}`"),
        Change::NetworkAdded { network } => format!("the network card `{network}` was added"),
        Change::NetworkRemoved { network } => {
            format!("the guest has released the network card `{network}`")
        }
        Change::ShareAdded { share } => format!("the shared directory `{share}` was added"),
        Change::ShareRemoved { share } => {
            format!("the guest has released the shared directory `{share}`")
        }
        Change::VhostUserAdded { vhost_user } => {
            format!("the vhost-user device `{vhost_user}` was added")
        }
        Change::VhostUserRemoved { vhost_user } => {
            format!("the guest has released the vhost-user device `{vhost_user}`")
        }
        Change::PmemAdded { pmem } => format!("the pmem device `{pmem}` was added"),
        Change::PmemRemoved { pmem } => {
            format!("the guest has released the pmem device `{pmem}`")
        }
        Change::HostDeviceAdded { host_device } => {
            format!("the PCI device `{host_device}` of the host was added")
        }
        Change::HostDeviceRemoved { host_device } => {
            format!("the guest has released the PCI device `{host_device}` of the host")
        }
        Change::ShutdownRequested => "shutdown requested".to_owned(),
        Change::Panicked => "the guest kernel panicked".to_owned(),
        Change::Rebooted => "rebooted by the guest".to_owned(),
        Change::DeadlinePassed => "the deadline has passed".to_owned(),
        Change::Stopped { stop } => describe(stop),
        Change::Missed => "(earlier events were discarded)".to_owned(),
        _ => "unknown event; use a newer version of kiln".to_owned(),
    };
    writeln!(
        output,
        "{}  {}",
        escape_line(&event.time),
        escape_line(&what)
    )
}

/// Returns the part of a snapshot that is written, in percent.
pub(crate) fn percentage(written: ByteSize, size: ByteSize) -> u64 {
    let percent = written.as_u64().saturating_mul(100);
    percent.checked_div(size.as_u64()).unwrap_or(100)
}

/// Describes the stop of a VM.
fn describe(stop: &Stop) -> String {
    let reason = &stop.reason;
    match (&stop.problem, stop.exit_code) {
        (Some(problem), _) => format!("stopped ({reason}): {}", problem.detail),
        (None, Some(code)) => format!("stopped ({reason}): exit code {code}"),
        (None, None) => format!("stopped ({reason})"),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use kiln_api::StopReason;

    use super::*;

    #[test]
    fn events_end_with_the_stop_of_a_vm_that_does_not_run_again() {
        let stop = Stop {
            reason: StopReason::Killed,
            problem: None,
            exit_code: None,
        };
        let stopped = Change::Stopped { stop };
        let last_after = |change: &Change, answers: &[Option<VmState>]| {
            let answers = RefCell::new(answers.iter().copied());
            is_last(change, || answers.borrow_mut().next().flatten())
        };
        assert!(last_after(&stopped, &[Some(VmState::Stopped)]));
        assert!(!last_after(&stopped, &[Some(VmState::Running)]));
        assert!(!last_after(&stopped, &[None, None, Some(VmState::Running)]));
        // The VM never responds.
        assert!(last_after(&stopped, &[]));
        assert!(!last_after(&Change::Started, &[Some(VmState::Stopped)]));
    }
}
