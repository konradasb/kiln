//! CPU affinity of the harness and the VMMs.

use std::io;
use std::str::FromStr;

/// A list of CPUs in the format of the Linux kernel, such as `1-8,10`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CpuList(pub(crate) Vec<usize>);

impl FromStr for CpuList {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let number = |text: &str| {
            let number = text.parse::<usize>();
            number.map_err(|error| format!("`{text}` is not the number of a CPU: {error}"))
        };
        let mut cpus = Vec::new();
        for part in text.split(',') {
            let (first, last) = part.split_once('-').unwrap_or((part, part));
            let (first, last) = (number(first)?, number(last)?);
            if first > last {
                return Err(format!("the range `{part}` is empty"));
            }
            cpus.extend(first..=last);
        }
        Ok(Self(cpus))
    }
}

/// The CPUs of the harness and of the VMMs. The two sets are disjoint, so that the harness does not
/// slow down the VMM that it measures.
#[derive(Clone, Debug)]
pub(crate) struct CpuPlan {
    /// The CPUs of the harness.
    harness: Vec<usize>,
    /// The CPUs of the VMMs.
    vmms: Vec<usize>,
}

impl CpuPlan {
    /// Returns a plan with these CPUs.
    pub(crate) fn new(harness: Vec<usize>, vmms: Vec<usize>) -> Self {
        Self { harness, vmms }
    }

    /// Runs `start`, which starts a VMM, on the CPUs of the VMMs, and then moves this thread to the
    /// CPUs of the harness. A process inherits the affinity of the thread that starts it, so no
    /// code has to run between `fork` and `exec`.
    pub(crate) fn start_on_vmm_cpus<T>(
        &self,
        start: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        restrict_to(&self.vmms)?;
        let started = start();
        restrict_to(&self.harness)?;
        started
    }

    /// Runs `start`, which starts another program, on the CPUs of the harness.
    pub(crate) fn start_on_harness_cpu<T>(
        &self,
        start: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        restrict_to(&self.harness)?;
        start()
    }
}

/// Restricts the calling thread to these CPUs.
#[cfg(target_os = "linux")]
fn restrict_to(cpus: &[usize]) -> io::Result<()> {
    use rustix::thread::{CpuSet, sched_setaffinity};

    let mut set = CpuSet::new();
    for cpu in cpus {
        if *cpu >= CpuSet::MAX_CPU {
            return Err(io::Error::other(format!("CPU {cpu} does not exist")));
        }
        set.set(*cpu);
    }
    Ok(sched_setaffinity(None, &set)?)
}

/// Always fails: CPU affinity requires Linux. The harness compiles on other platforms only for the
/// unit tests of its other parts.
#[cfg(not(target_os = "linux"))]
fn restrict_to(_cpus: &[usize]) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_contains_numbers_and_ranges() {
        let list = |text: &str| text.parse::<CpuList>().map(|list| list.0);
        assert_eq!(list("2,3"), Ok(vec![2, 3]));
        assert_eq!(list("1-3,8"), Ok(vec![1, 2, 3, 8]));
        for wrong in ["", "2,", "3-1", "a", "1-"] {
            assert!(list(wrong).is_err(), "{wrong}");
        }
    }
}
