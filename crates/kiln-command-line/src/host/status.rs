//! `kiln host status`: the version of Kiln and the free resources of this host.
//!
//! `kiln host ls` runs this command on each host.

use std::fs;
use std::io::Write;

use clap::Args;
use kiln_api::VmState;
use kiln_ssh_hosts::{CpuStatus, HostStatus, MemoryStatus, VmCounts};
use kiln_units::ByteSize;

use crate::Error;
use crate::background::BackgroundVm;
use crate::failure::{Failure, host_failure};
use crate::output_format::write_document;

/// The arguments of `kiln host status`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln host status | jq .memory.free

`kiln host ls` runs this command on each host. `cpu.free` is the number of CPUs without the load
average of the last minute, and `memory.free` includes the page cache. The VMs are those of the
current user.")]
pub(super) struct Status {}

impl Status {
    /// Prints the status.
    #[expect(clippy::unused_self, reason = "the command has no options yet")]
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vms = BackgroundVm::all_with_states()?;
        let running = vms.iter().filter(|(_, vm)| vm.state == VmState::Running);
        let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
        let status = HostStatus {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            cpu: cpu_in(&read("/proc/cpuinfo")?, &read("/proc/loadavg")?),
            memory: memory_in(&read("/proc/meminfo")?),
            vms: VmCounts {
                total: count(vms.len()),
                running: count(running.count()),
            },
        };
        write_document(output, &status)?;
        Ok(())
    }
}

/// Reads a file of the kernel.
fn read(path: &str) -> Result<String, Failure> {
    fs::read_to_string(path).map_err(|error| host_failure(&format!("to read {path}"), &error))
}

/// Returns the values of a field in a file of `/proc` with lines such as `name : value`.
fn values<'text>(text: &'text str, name: &str) -> impl Iterator<Item = &'text str> {
    let lines = text.lines().filter_map(|line| line.split_once(':'));
    let lines = lines.filter(move |(key, _)| key.trim() == name);
    lines.map(|(_, value)| value.trim())
}

/// Returns the status of the CPUs from the contents of `/proc/cpuinfo` and `/proc/loadavg`.
fn cpu_in(processors: &str, load: &str) -> CpuStatus {
    let field = |name| values(processors, name).next();
    // aarch64 has only numbers.
    let model = field("model name").map(str::to_owned).or_else(|| {
        let (implementer, part) = (field("CPU implementer")?, field("CPU part")?);
        Some(format!("implementer {implementer}, part {part}"))
    });
    let count = values(processors, "processor").count();
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    let load = load.split(' ').next();
    let load = load.and_then(|load| load.parse::<f64>().ok());
    CpuStatus {
        model: model.unwrap_or_else(|| "unknown".to_owned()),
        count,
        free: (f64::from(count) - load.unwrap_or_default()).max(0.0),
    }
}

/// Returns the status of the memory from the contents of `/proc/meminfo`.
fn memory_in(text: &str) -> MemoryStatus {
    let size = |name| {
        let kibibytes = values(text, name).next().and_then(|value| {
            let number = value.strip_suffix("kB")?.trim();
            number.parse::<u64>().ok()
        });
        ByteSize::from_bytes(kibibytes.unwrap_or_default().saturating_mul(1024))
    };
    MemoryStatus {
        total: size("MemTotal"),
        free: size("MemAvailable"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_of_the_kernel_are_parsed() {
        let processor = "processor\t: 0\nmodel name\t: Intel(R) N100\nflags\t\t: fpu\n\n";
        let cpu = cpu_in(&processor.repeat(4), "1.50 0.10 0.05 1/300 4242\n");
        assert_eq!(cpu.model, "Intel(R) N100");
        assert_eq!(cpu.count, 4);
        assert!((cpu.free - 2.5).abs() < 1e-9);
        let processor = "processor\t: 0\nCPU implementer\t: 0x41\nCPU part\t: 0xd0c\n";
        let cpu = cpu_in(processor, "7.00 0.10 0.05 1/300 4242\n");
        assert_eq!(cpu.model, "implementer 0x41, part 0xd0c");
        assert!(cpu.free.abs() < 1e-9);
        let memory = memory_in("MemTotal:   16 kB\nMemFree:  1 kB\nMemAvailable:   8 kB\n");
        assert_eq!(memory.total, ByteSize::from_kib(16));
        assert_eq!(memory.free, ByteSize::from_kib(8));
    }
}
