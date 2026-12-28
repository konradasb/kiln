//! `kiln host ls`: the hosts and their free resources.

use std::io::{self, Write};

use clap::Args;
use kiln_ssh_hosts::{Host, HostError, HostList, HostStatus};
use kiln_units::ByteSize;
use serde::Serialize;

use crate::Error;
use crate::concurrent_operations::for_all;
use crate::failure::Failure;
use crate::output_format::{Format, write_document, write_rows};
use crate::terminal_text::escape_line;

/// The content of a cell without a value.
const NO_VALUE: &str = "-";

/// The arguments of `kiln host ls`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln host ls
  kiln host ls --output json | jq -r '.hosts[] | select(.state == \"ready\") | .name'

The command queries all hosts at the same time, and waits at most 20 s. FREE CPUS is the number of
CPUs without the load average of the last minute. The number of VMs is that of the user in the
destination of the host.

The state is `ready`, `unreachable` if there is no SSH connection, or `unusable`, for example without
an installation of Kiln. The reason is on standard error, and the exit code is then 1.")]
pub(super) struct List {
    /// Output format.
    #[arg(short, long, value_enum, default_value = "table")]
    output: Format,
}

/// The JSON output.
#[derive(Debug, Serialize)]
struct HostDocuments<'hosts> {
    /// The hosts, sorted by name.
    hosts: Vec<HostDocument<'hosts>>,
}

/// A host in the JSON output.
#[derive(Debug, Serialize)]
struct HostDocument<'host> {
    /// The name.
    name: &'host str,
    /// The destination for `ssh`.
    destination: &'host str,
    /// Whether the host can be used.
    state: HostState,
    /// The resources of a usable host.
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<HostStatus>,
    /// The reason why the host cannot be used.
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<HostProblem>,
}

/// The state of a host.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum HostState {
    /// Kiln on the host has answered.
    Ready,
    /// There is no connection.
    Unreachable,
    /// The host is reachable, but cannot run the command.
    Unusable,
}

/// The reason for a missing answer of a host.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct HostProblem {
    /// The error code.
    code: String,
    /// The reason.
    detail: String,
    /// The fix, if there is a specific one.
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<String>,
}

impl List {
    /// Prints the hosts.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let hosts = HostList::of_user().map_err(Failure::from)?.hosts();
        let mut failures = Vec::new();
        let results = for_all(&hosts, Host::status);
        let answers = hosts.iter().zip(results);
        let hosts: Vec<_> = answers
            .map(|(host, status)| HostDocument::new(host, status, &mut failures))
            .collect();
        match self.output {
            Format::Table => write_table(output, &hosts)?,
            Format::Json => write_document(output, &HostDocuments { hosts })?,
        }
        output.flush()?;
        Error::unless_empty(failures)
    }
}

impl HostProblem {
    /// Returns the problem for a failure.
    pub(crate) fn of(failure: &Failure) -> Self {
        Self {
            code: failure.code.to_string(),
            detail: failure.detail.clone(),
            fix: failure.fix.clone(),
        }
    }
}

impl<'host> HostDocument<'host> {
    /// Returns the document for the answer of a host, and adds its failure to `failures`.
    fn new(
        host: &'host Host,
        status: Result<HostStatus, HostError>,
        failures: &mut Vec<Failure>,
    ) -> Self {
        let (state, status, problem) = match status {
            Ok(status) => (HostState::Ready, Some(status), None),
            Err(error) => {
                let state = match &error {
                    HostError::NotReached { .. } | HostError::TimedOut { .. } => {
                        HostState::Unreachable
                    }
                    _ => HostState::Unusable,
                };
                let failure = Failure::from(error);
                let problem = HostProblem::of(&failure);
                failures.push(failure);
                (state, None, Some(problem))
            }
        };
        Self {
            name: host.name(),
            destination: host.destination().as_str(),
            state,
            status,
            problem,
        }
    }

    /// Returns the cells of the table.
    fn cells(&self) -> [String; 8] {
        let state = match self.state {
            HostState::Ready => "ready",
            HostState::Unreachable => "unreachable",
            HostState::Unusable => "unusable",
        };
        let [name, destination, state] = [self.name, self.destination, state].map(str::to_owned);
        let Some(status) = &self.status else {
            let none = || NO_VALUE.to_owned();
            let [version, cpus, memory, vms, model] = [(); 5].map(|()| none());
            return [name, destination, state, version, cpus, memory, vms, model];
        };
        let HostStatus {
            version,
            cpu,
            memory,
            vms,
        } = status;
        [
            name,
            destination,
            state,
            escape_line(version),
            format!("{:.1}/{}", cpu.free, cpu.count),
            format!("{}/{}", gibibytes(memory.free), gibibytes(memory.total)),
            format!("{} ({} running)", vms.total, vms.running),
            escape_line(&cpu.model),
        ]
    }
}

/// Writes a table with one line for each host.
fn write_table(output: &mut dyn Write, hosts: &[HostDocument<'_>]) -> io::Result<()> {
    let titles = [
        "NAME",
        "DESTINATION",
        "STATE",
        "VERSION",
        "FREE CPUS",
        "FREE MEMORY",
        "VMS",
        "CPU MODEL",
    ];
    let mut rows = vec![titles.map(str::to_owned)];
    rows.extend(hosts.iter().map(HostDocument::cells));
    write_rows(output, &rows)
}

/// Returns a size in GiB with one decimal place.
fn gibibytes(size: ByteSize) -> String {
    let tenths = size.as_u64().saturating_mul(10) >> 30;
    format!("{}.{}GiB", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use kiln_ssh_hosts::{CpuStatus, MemoryStatus, VmCounts};

    use super::*;

    #[test]
    fn a_host_cannot_change_the_table() {
        let document = |name, state, status| HostDocument {
            name,
            destination: "root@10.0.0.2",
            state,
            status,
            problem: None,
        };
        let status = HostStatus {
            version: "1.1.0\u{1b}[2J".to_owned(),
            cpu: CpuStatus {
                model: "a\nb".to_owned(),
                count: 8,
                free: 6.25,
            },
            memory: MemoryStatus {
                total: ByteSize::from_bytes(16 << 30),
                free: ByteSize::from_bytes((10 << 30) + (1 << 29)),
            },
            vms: VmCounts {
                total: 3,
                running: 2,
            },
        };
        let hosts = vec![
            document("fra1", HostState::Ready, Some(status)),
            document("fra2", HostState::Unreachable, None),
        ];
        let mut output = Vec::new();
        write_table(&mut output, &hosts).unwrap();
        let expected = "\
NAME  DESTINATION    STATE        VERSION         FREE CPUS  FREE MEMORY      VMS            CPU MODEL
fra1  root@10.0.0.2  ready        1.1.0\\u001b[2J  6.2/8      10.5GiB/16.0GiB  3 (2 running)  a\\nb
fra2  root@10.0.0.2  unreachable  -               -          -                -              -
";
        assert_eq!(String::from_utf8(output).unwrap(), expected);
    }
}
