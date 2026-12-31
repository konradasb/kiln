//! `kiln events`: the events of a VM.

use std::io::{self, Write};

use clap::Args;
use kiln_api::{Change, Event, Stop};
use kiln_units::ByteSize;

use crate::Error;
use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::output_format::Format;
use crate::terminal_text::{escape, escape_line};

/// The arguments of `kiln events`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln events web
  kiln events --output json web | jq -r .type

The command first prints all past events of the VM, then follows new ones until the VM stops.")]
pub(crate) struct Events {
    /// Name of the VM, a unique prefix of it, or the URL of a remote VM.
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
        for event in vm.client().events()? {
            let event = event.map_err(Failure::from)?;
            match self.output {
                Format::Table => write_line(output, &event)?,
                Format::Json => {
                    let document = serde_json::to_string(&event).map_err(io::Error::from)?;
                    writeln!(output, "{}", escape(&document))?;
                }
            }
            output.flush()?;
            // A VM that has started again in the same process still has the event of its stop.
            if matches!(event.change, Change::Stopped { .. }) && vm.has_stopped() {
                break;
            }
        }
        Ok(())
    }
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
