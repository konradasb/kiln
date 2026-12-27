//! Execution of fio in a guest, and its results.

use std::time::Duration;

use serde_json::Value;
use thiserror::Error;

use crate::control::{ControlError, ControlledVmm};
use crate::vmm::Vmm;

/// The time limit of a workload, including the start of fio and its warm-up.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The workloads.
pub(crate) const WORKLOADS: [Job; 6] = [
    random(Direction::Read, 1),
    random(Direction::Write, 1),
    random(Direction::Read, 32),
    random(Direction::Write, 32),
    Job {
        direction: Direction::Read,
        pattern: Pattern::Sequential,
        queue_depth: 8,
    },
    Job {
        direction: Direction::Write,
        pattern: Pattern::Sequential,
        queue_depth: 8,
    },
];

/// Returns a workload with random blocks.
const fn random(direction: Direction, queue_depth: u32) -> Job {
    Job {
        direction,
        pattern: Pattern::Random,
        queue_depth,
    }
}

/// The error of a workload.
#[derive(Debug, Error)]
pub(crate) enum FioError {
    /// The command in the guest failed.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The output of fio contains no result.
    #[error("fio reported no result with {}: {output}", vmm.name())]
    NoResult {
        /// The VMM.
        vmm: Vmm,
        /// The output of fio.
        output: String,
    },
}

/// Runs all workloads in a guest, on this disk or file, and returns their results.
pub(crate) fn run_workloads(
    controlled: &ControlledVmm<'_>,
    vmm: Vmm,
    file: &str,
) -> Result<[f64; WORKLOADS.len()], FioError> {
    let mut results = [0.0; WORKLOADS.len()];
    for (job, result) in WORKLOADS.iter().zip(&mut results) {
        let output = controlled.run_in_guest(&job.command(file), TIMEOUT)?;
        *result = job
            .result(&output)
            .ok_or(FioError::NoResult { vmm, output })?;
    }
    Ok(results)
}

/// The direction of the transfers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Direction {
    /// Reads.
    Read,
    /// Writes.
    Write,
}

/// The access pattern, which determines the measured quantity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Pattern {
    /// Random blocks of 4 KiB, measured in operations per second.
    Random,
    /// Sequential blocks of 1 MiB, measured in MiB per second.
    Sequential,
}

/// A workload.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Job {
    /// The direction.
    pub(crate) direction: Direction,
    /// The access pattern.
    pub(crate) pattern: Pattern,
    /// The queue depth.
    pub(crate) queue_depth: u32,
}

impl Job {
    /// Returns the shell command that runs the workload on a disk or file, for one second after
    /// a warm-up.
    fn command(self, file: &str) -> String {
        let access = match (self.pattern, self.direction) {
            (Pattern::Random, Direction::Read) => "randread",
            (Pattern::Random, Direction::Write) => "randwrite",
            (Pattern::Sequential, Direction::Read) => "read",
            (Pattern::Sequential, Direction::Write) => "write",
        };
        let block_size = match self.pattern {
            Pattern::Random => "4k",
            Pattern::Sequential => "1M",
        };
        format!(
            "fio --name=job --filename={file} --direct=1 --ioengine=libaio --rw={access} \
             --bs={block_size} --iodepth={} --norandommap --randrepeat=0 --time_based \
             --ramp_time=200ms --runtime=1s --output-format=json",
            self.queue_depth
        )
    }

    /// Finds the result of the workload in the output of fio. Returns `None` if there is no result,
    /// or if no operation completed.
    fn result(self, output: &str) -> Option<f64> {
        // fio may write warnings before the report.
        let report: Value = serde_json::from_str(output.get(output.find('{')?..)?).ok()?;
        let job = report.get("jobs")?.get(0)?;
        let totals = job.get(match self.direction {
            Direction::Read => "read",
            Direction::Write => "write",
        })?;
        let result = match self.pattern {
            Pattern::Random => totals.get("iops")?.as_f64()?,
            Pattern::Sequential => totals.get("bw_bytes")?.as_f64()? / (1024.0 * 1024.0),
        };
        (result > 0.0).then_some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUT: &str = r#"fio: a warning
        {"fio version": "fio-3.43", "jobs": [{
            "read": {"iops": 1234.5, "bw_bytes": 0},
            "write": {"iops": 0.0, "bw_bytes": 209715200}
        }]}
        "#;

    fn job(direction: Direction, pattern: Pattern) -> Job {
        Job {
            direction,
            pattern,
            queue_depth: 1,
        }
    }

    #[test]
    fn each_pattern_has_its_own_unit() {
        assert_eq!(
            job(Direction::Read, Pattern::Random).result(OUTPUT),
            Some(1234.5)
        );
        assert_eq!(
            job(Direction::Write, Pattern::Sequential).result(OUTPUT),
            Some(200.0)
        );
    }

    #[test]
    fn a_job_without_operations_has_no_result() {
        assert_eq!(job(Direction::Write, Pattern::Random).result(OUTPUT), None);
        assert_eq!(
            job(Direction::Read, Pattern::Random).result("fio: failed"),
            None
        );
        assert_eq!(job(Direction::Read, Pattern::Random).result("{}"), None);
    }
}
