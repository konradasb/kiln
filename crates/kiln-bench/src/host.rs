//! Description of the host, and its load.

use std::process::Command;
use std::time::{Duration, Instant};
use std::{fs, io, thread};

use serde::Serialize;
use thiserror::Error;

use crate::vmm::{Artifacts, Vmm};

/// The maximum load by other work at the start of a benchmark, as a fraction of all CPUs.
const QUIET: f64 = 0.15;

/// The time limit for the wait for a lower load.
const PATIENCE: Duration = Duration::from_secs(60);

/// The duration of a load measurement.
const OBSERVATION: Duration = Duration::from_secs(1);

/// The file with the use of the memory of the host.
const MEMORY_USE: &str = "/proc/meminfo";

/// The error of a query.
#[derive(Debug, Error)]
pub(crate) enum HostError {
    /// A file or program could not be read.
    #[error("cannot read {what}: {source}")]
    Unreadable {
        /// The name of the source.
        what: String,
        /// The cause.
        source: io::Error,
    },
    /// A file of the kernel has an unknown format.
    #[error("{path} has an unknown format")]
    Format {
        /// The path.
        path: &'static str,
    },
    /// The load by other work remained too high.
    #[error("other work uses {:.0}% of the CPU time of the host; try again later", busy * 100.0)]
    Busy {
        /// The load as a fraction of all CPUs.
        busy: f64,
    },
}

/// The host and the versions that the results apply to.
#[derive(Debug, Serialize)]
pub(crate) struct HostDescription {
    /// The processor model.
    pub(crate) processor: String,
    /// The number of CPUs.
    pub(crate) cpus: usize,
    /// The settings that affect the clock rate. A processor with a constant rate has none.
    pub(crate) clock: Vec<String>,
    /// The kernel release.
    pub(crate) kernel: String,
    /// The version of each VMM, in the order of the runs.
    pub(crate) versions: Vec<String>,
}

/// Describes the host, with these settings for the clock rate, and its VMMs.
pub(crate) fn describe(
    artifacts: &Artifacts,
    vmms: &[Vmm],
    clock: Vec<String>,
) -> Result<HostDescription, HostError> {
    let processors = read("/proc/cpuinfo")?;
    let versions = vmms
        .iter()
        .map(|vmm| version(artifacts, *vmm))
        .collect::<Result<_, _>>()?;
    Ok(HostDescription {
        processor: processor_model(&processors),
        cpus: processors
            .lines()
            .filter(|line| line.starts_with("processor"))
            .count(),
        clock,
        kernel: read("/proc/sys/kernel/osrelease")?.trim().to_owned(),
        versions,
    })
}

/// Returns the processor model in `/proc/cpuinfo`. On aarch64, Linux reports numbers instead of a
/// name, for example implementer 0x41 and part 0xd40 for an Arm Neoverse V1.
fn processor_model(processors: &str) -> String {
    let field = |name: &str| {
        processors.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == name).then(|| value.trim())
        })
    };
    if let Some(name) = field("model name") {
        return name.to_owned();
    }
    match (field("CPU implementer"), field("CPU part")) {
        (Some(implementer), Some(part)) => format!("implementer {implementer}, part {part}"),
        _ => "unknown".to_owned(),
    }
}

/// Returns the first line of the output of `--version`.
fn version(artifacts: &Artifacts, vmm: Vmm) -> Result<String, HostError> {
    let program = artifacts.program(vmm);
    let output = Command::new(&program)
        .arg("--version")
        .output()
        .map_err(|source| HostError::Unreadable {
            what: program.display().to_string(),
            source,
        })?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text.lines().next().unwrap_or_default().trim().to_owned())
}

/// Waits until the load is low enough, and returns it.
pub(crate) fn wait_until_quiet() -> Result<f64, HostError> {
    let started = Instant::now();
    loop {
        let busy = busy_fraction()?;
        if busy <= QUIET {
            return Ok(busy);
        }
        if started.elapsed() > PATIENCE {
            return Err(HostError::Busy { busy });
        }
    }
}

/// Returns the load over the next second, as a fraction of all CPU time.
pub(crate) fn busy_fraction() -> Result<f64, HostError> {
    let before = CpuTime::now()?;
    thread::sleep(OBSERVATION);
    Ok(CpuTime::now()?.busy_since(&before))
}

/// The CPU time since the start of the host, in ticks.
#[derive(Debug, PartialEq)]
struct CpuTime {
    /// The idle ticks, including those that waited for I/O.
    idle: f64,
    /// All ticks.
    total: f64,
}

impl CpuTime {
    /// Reads the current counters.
    fn now() -> Result<Self, HostError> {
        Self::parse(&read("/proc/stat")?).ok_or(HostError::Format { path: "/proc/stat" })
    }

    /// Parses the first line of `/proc/stat`, the sum over all CPUs.
    fn parse(text: &str) -> Option<Self> {
        let ticks: Vec<f64> = text
            .lines()
            .next()?
            .strip_prefix("cpu ")?
            .split_whitespace()
            // The last two columns, guest time, are already included in others.
            .take(8)
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()?;
        Some(Self {
            idle: ticks.get(3)? + ticks.get(4)?,
            total: ticks.iter().sum(),
        })
    }

    /// Returns the fraction of non-idle time since `earlier`.
    fn busy_since(&self, earlier: &Self) -> f64 {
        let total = self.total - earlier.total;
        if total <= 0.0 {
            0.0
        } else {
            1.0 - (self.idle - earlier.idle) / total
        }
    }
}

/// Returns the memory of the host that new programs could use, in MiB. It includes the page cache.
pub(crate) fn available_memory_mib() -> Result<f64, HostError> {
    parse_available_memory(&read(MEMORY_USE)?).ok_or(HostError::Format { path: MEMORY_USE })
}

/// Returns the available memory in the text of `/proc/meminfo`, in MiB.
fn parse_available_memory(text: &str) -> Option<f64> {
    let mut lines = text.lines();
    let value = lines.find_map(|line| line.strip_prefix("MemAvailable:"))?;
    let kibibytes: f64 = value.trim().strip_suffix(" kB")?.parse().ok()?;
    Some(kibibytes / 1024.0)
}

/// Reads a text file of the kernel.
fn read(path: &str) -> Result<String, HostError> {
    fs::read_to_string(path).map_err(|source| HostError::Unreadable {
        what: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_available_memory_is_in_mebibytes() {
        let text = "MemTotal:       16000000 kB\nMemFree: 1 kB\nMemAvailable:    2097152 kB\n";
        assert_eq!(parse_available_memory(text), Some(2048.0));
        assert_eq!(parse_available_memory("MemFree: 1 kB\n"), None);
    }

    #[test]
    fn the_load_is_the_non_idle_fraction() {
        let before = CpuTime::parse("cpu  100 0 100 700 100 0 0 0 50 0\ncpu0 1 2\n").unwrap();
        let after = CpuTime::parse("cpu  120 0 105 770 105 0 0 0 60 0\n").unwrap();
        assert_eq!(
            before,
            CpuTime {
                idle: 800.0,
                total: 1000.0
            }
        );
        assert!((after.busy_since(&before) - 0.25).abs() < 1e-9);
    }

    #[test]
    fn the_processor_model_is_a_name_or_numbers() {
        let intel = "processor\t: 0\nmodel\t\t: 122\nmodel name\t: Intel(R) Pentium(R)\n";
        assert_eq!(processor_model(intel), "Intel(R) Pentium(R)");
        let arm = "processor\t: 0\nCPU implementer\t: 0x41\nCPU part\t: 0xd40\n";
        assert_eq!(processor_model(arm), "implementer 0x41, part 0xd40");
        assert_eq!(processor_model("processor\t: 0\n"), "unknown");
    }

    #[test]
    fn malformed_counters_are_refused() {
        assert_eq!(CpuTime::parse(""), None);
        assert_eq!(CpuTime::parse("cpu  1 2 three 4 5"), None);
        assert_eq!(CpuTime::parse("cpu  1 2"), None);
    }
}
