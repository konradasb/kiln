//! `kiln ps`: the list of VMs.

mod all_hosts;

use std::io::{self, Write};

use clap::Args;
use kiln_api::{Stop, Vm, VmList};

use crate::Error;
use crate::background::{BackgroundVm, WaitingProcess};
use crate::output_format::{Format, write_document, write_rows};
use crate::terminal_text::escape_line;

/// The arguments of `kiln ps`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln ps
  kiln ps --output json | jq -r '.vms[] | select(.state == \"running\") | .name'
  kiln ps --all-hosts
  kiln --host fra1 ps

The state `waiting` is that of a process of `kiln serve --detach` without a VM. The JSON output
contains only VMs.

With --all-hosts, the command queries all hosts of `kiln host ls` at the same time, and waits at most
20 s. It does not list the VMs of this host, or processes in the state `waiting`. If a host does not
answer, its failure is on standard error and in the field `failures` of the JSON output, the VMs of
the other hosts are still listed, and the exit code is that of the first failure.")]
pub(crate) struct List {
    /// Output format.
    #[arg(short, long, value_enum, default_value = "table")]
    output: Format,
    /// List the VMs of all hosts in `kiln host ls`.
    #[arg(long)]
    all_hosts: bool,
}

/// The titles of the columns.
const TITLES: [&str; 5] = ["NAME", "STATE", "VCPUS", "MEMORY", "PROCESS"];

impl List {
    /// Prints the VMs of the current user.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        if self.all_hosts {
            return all_hosts::print(output, self.output);
        }
        // In the opposite order, a VM that arrives meanwhile would be missing.
        let mut waiting = BackgroundVm::all_waiting()?;
        let vms = BackgroundVm::all_with_states()?
            .into_iter()
            .map(|(_, vm)| vm)
            .collect::<Vec<_>>();
        waiting.retain(|process| vms.iter().all(|vm| vm.name != process.name));
        match self.output {
            Format::Table => write_table(output, &vms, &waiting)?,
            Format::Json => write_document(output, &VmList { vms })?,
        }
        Ok(())
    }
}

/// Returns the cells of the table for a VM.
fn cells_of(vm: &Vm) -> [String; TITLES.len()] {
    let state = match &vm.stop {
        Some(Stop {
            exit_code: Some(code),
            ..
        }) => format!("{} (exit code {code})", vm.state),
        Some(stop) => format!("{} ({})", vm.state, stop.reason),
        None if vm.panicked => format!("{} (panicked)", vm.state),
        None => vm.state.to_string(),
    };
    let process = match &vm.stop {
        Some(_) => "-".to_owned(),
        None => vm.process.id.to_string(),
    };
    let (vcpus, memory) = (vm.spec.cpu.count, vm.spec.memory.size);
    [
        escape_line(&vm.name),
        state,
        vcpus.to_string(),
        memory.to_string(),
        process,
    ]
}

/// Writes a table with one line for each VM, and for each process that waits for one.
fn write_table(output: &mut dyn Write, vms: &[Vm], waiting: &[WaitingProcess]) -> io::Result<()> {
    let mut rows = vec![TITLES.map(str::to_owned)];
    rows.extend(vms.iter().map(cells_of));
    rows.extend(waiting.iter().map(|process| {
        let (name, id) = (escape_line(&process.name), process.id.to_string());
        [
            name,
            "waiting".to_owned(),
            "-".to_owned(),
            "-".to_owned(),
            id,
        ]
    }));
    write_rows(output, &rows)
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
