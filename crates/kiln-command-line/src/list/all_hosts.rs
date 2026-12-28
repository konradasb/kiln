//! `kiln ps --all-hosts`: the VMs of all hosts.
//!
//! The document is an interface: `vms` has the documents of `kiln ps` with the additional field
//! `host`, and `failures` the hosts without an answer.

use std::io::Write;

use kiln_api::Vm;
use kiln_ssh_hosts::{Host, HostList};
use serde::Serialize;

use super::{TITLES, cells_of};
use crate::Error;
use crate::concurrent_operations::for_all;
use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::host::HostProblem;
use crate::output_format::{Format, write_document, write_rows};
use crate::terminal_text::escape_line;

/// The JSON output.
#[derive(Debug, Serialize)]
struct Answers<'hosts> {
    /// The VMs, sorted by host and name.
    vms: Vec<VmOfHost<'hosts>>,
    /// The hosts without an answer.
    failures: Vec<HostFailure<'hosts>>,
}

/// A VM with its host.
#[derive(Debug, Serialize)]
struct VmOfHost<'host> {
    /// The name of the host.
    host: &'host str,
    /// The VM.
    #[serde(flatten)]
    vm: Vm,
}

/// The failure of a host.
#[derive(Debug, Serialize)]
struct HostFailure<'host> {
    /// The name of the host.
    host: &'host str,
    /// The reason.
    #[serde(flatten)]
    problem: HostProblem,
}

/// Prints the VMs of all hosts. A failure of a host does not affect the others.
pub(super) fn print(output: &mut dyn Write, format: Format) -> Result<(), Error> {
    let hosts = HostList::of_user().map_err(Failure::from)?.hosts();
    if hosts.is_empty() {
        tell(format_args!(
            "there are no hosts; `kiln host add NAME USER@ADDRESS` adds one"
        ));
    }
    let mut answers = Answers {
        vms: Vec::new(),
        failures: Vec::new(),
    };
    let mut failures = Vec::new();
    for (host, answer) in hosts.iter().zip(for_all(&hosts, Host::vms)) {
        let host = host.name();
        match answer {
            Ok(answer) => {
                for warning in &answer.warnings {
                    tell(format_args!("{host}: {}", escape_line(warning)));
                }
                let vms = answer.vms.into_iter();
                answers.vms.extend(vms.map(|vm| VmOfHost { host, vm }));
            }
            Err(error) => {
                let failure = Failure::from(error);
                let problem = HostProblem::of(&failure);
                answers.failures.push(HostFailure { host, problem });
                failures.push(failure);
            }
        }
    }
    match format {
        Format::Table => {
            let [name, state, vcpus, memory, process] = TITLES;
            let titles = ["HOST", name, state, vcpus, memory, process];
            let mut rows = vec![titles.map(str::to_owned)];
            rows.extend(answers.vms.iter().map(|VmOfHost { host, vm }| {
                let [name, state, vcpus, memory, process] = cells_of(vm);
                [(*host).to_owned(), name, state, vcpus, memory, process]
            }));
            write_rows(output, &rows)?;
        }
        Format::Json => write_document(output, &answers)?,
    }
    output.flush()?;
    Error::unless_empty(failures)
}
