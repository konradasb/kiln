//! The results of snapshots, forks and migrations, and of the crash dumps and snapshots at a panic.
//!
//! The VM continues after a failure of such an operation, and only the client receives the error.
//! The process therefore also counts the results for the metrics, and logs each error.

use std::collections::BTreeMap;
use std::fmt;

use kiln_api::{Forks, Problem};
use kiln_error_codes::ErrorCode;
use kiln_spec::LifecycleSpec;
use kiln_vmm::{PanicSaves, SnapshotTarget};

use super::OneVm;

/// The number of operations with one result.
pub(super) type OperationCount = (Operation, OperationResult, u64);

/// An operation that copies the VM.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Operation {
    /// A snapshot, to files or as a stream.
    Snapshot,
    /// A fork, with any number of children.
    Fork,
    /// A migration to another process.
    Migration,
    /// The crash dump at a panic of the guest, which no client requests.
    PanicDump,
    /// The snapshot at a panic of the guest, which no client requests.
    PanicSnapshot,
}

/// The result of an operation.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum OperationResult {
    /// The operation is complete.
    Completed,
    /// Kiln could not complete the operation.
    Failed,
    /// The client has cancelled the operation, or has closed its connection.
    Cancelled,
}

/// The operations that clients request.
const OPERATIONS: [Operation; 3] = [Operation::Snapshot, Operation::Fork, Operation::Migration];

/// All results.
const RESULTS: [OperationResult; 3] = [
    OperationResult::Completed,
    OperationResult::Failed,
    OperationResult::Cancelled,
];

impl fmt::Display for Operation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Snapshot => "snapshot",
            Self::Fork => "fork",
            Self::Migration => "migration",
            Self::PanicDump => "panic_dump",
            Self::PanicSnapshot => "panic_snapshot",
        })
    }
}

impl fmt::Display for OperationResult {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        })
    }
}

/// The number of operations with each result.
#[derive(Clone, Debug, Default)]
pub(crate) struct OperationCounts {
    /// The numbers that are not zero.
    counts: BTreeMap<(Operation, OperationResult), u64>,
    /// The snapshot or migration in progress.
    in_progress: Option<Operation>,
}

impl OperationCounts {
    /// Returns the number of operations for each operation and result, including zeros. The time
    /// series therefore exist before the first operation, and `increase()` finds it.
    pub(super) fn all(&self) -> impl Iterator<Item = OperationCount> {
        let pairs = OPERATIONS.into_iter().flat_map(|operation| {
            let results = RESULTS.into_iter();
            results.map(move |result| (operation, result))
        });
        pairs.map(|(operation, result)| {
            let count = self.counts.get(&(operation, result)).copied();
            (operation, result, count.unwrap_or(0))
        })
    }

    /// Counts an operation that has ended. Logs the error, if it has failed.
    pub(super) fn record(&mut self, operation: Operation, error: Option<&Problem>) {
        let result = match error {
            None => OperationResult::Completed,
            Some(problem) => {
                log::warn!("the {operation} has failed: {}", problem.detail);
                OperationResult::Failed
            }
        };
        self.add(operation, result);
    }

    /// Notes that a snapshot or a migration has started, or counts its failure. Another one can
    /// still be in progress after a failure.
    fn begin(&mut self, operation: Operation, error: Option<&Problem>) {
        match error {
            None => self.in_progress = Some(operation),
            Some(_) => self.record(operation, error),
        }
    }

    /// Counts the result of the snapshot or migration in progress. Crash dumps and merges of disk
    /// layers end in the same way, but are not counted.
    pub(super) fn end(&mut self, error: Option<&Problem>) {
        if let Some(operation) = self.in_progress.take() {
            self.record(operation, error);
        }
    }

    /// Counts the cancellation of the snapshot or migration in progress.
    pub(super) fn cancel(&mut self) {
        if let Some(operation) = self.in_progress.take() {
            self.add(operation, OperationResult::Cancelled);
        }
    }

    /// Adds one to a number.
    fn add(&mut self, operation: Operation, result: OperationResult) {
        let count = self.counts.entry((operation, result)).or_default();
        *count = count.saturating_add(1);
    }
}

/// Returns the number of crash dumps or snapshots at a panic for each result, including zeros.
/// Returns nothing if the spec requires neither.
pub(super) fn counts_at_panics(
    lifecycle: &LifecycleSpec,
    saves: PanicSaves,
) -> Vec<OperationCount> {
    let operation = if lifecycle.panic_dump.is_some() {
        Operation::PanicDump
    } else if lifecycle.panic_snapshot.is_some() {
        Operation::PanicSnapshot
    } else {
        return Vec::new();
    };
    vec![
        (operation, OperationResult::Completed, saves.completed),
        (operation, OperationResult::Failed, saves.failed),
        (operation, OperationResult::Cancelled, saves.cancelled),
    ]
}

impl OneVm {
    /// Starts a snapshot or a migration of the VM with this name.
    pub(super) fn begin_operation(
        &mut self,
        name: &str,
        operation: Operation,
        target: impl Into<SnapshotTarget>,
    ) -> Result<(), Box<Problem>> {
        let target = target.into();
        let started = self.operate(name, |vm| vm.save(target));
        if let Some(operations) = self.operations(name) {
            operations.begin(operation, started.as_ref().err().map(Box::as_ref));
        }
        started
    }

    /// Counts a fork of the VM with this name. A fork without one of its children has failed.
    pub(super) fn record_fork(&mut self, name: &str, forks: &Result<Forks, Box<Problem>>) {
        let Some(operations) = self.operations(name) else {
            return;
        };
        let error = match forks {
            // Kiln rejects such a request before the fork, like an invalid one for a snapshot.
            Err(problem) if problem.code == ErrorCode::InvalidValue.to_string() => return,
            Err(problem) => Some(&**problem),
            Ok(forks) => forks
                .children
                .iter()
                .find_map(|child| child.problem.as_ref()),
        };
        operations.record(Operation::Fork, error);
    }

    /// Returns the counts of the VM with this name.
    pub(super) fn operations(&mut self, name: &str) -> Option<&mut OperationCounts> {
        match self {
            Self::Present { vm, operations, .. } if vm.name() == name => Some(operations),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the numbers that are not zero.
    fn counts(operations: &OperationCounts) -> Vec<(String, u64)> {
        let counts = operations.all().filter(|(_, _, count)| *count > 0);
        counts
            .map(|(operation, result, count)| (format!("{operation} {result}"), count))
            .collect()
    }

    #[test]
    fn each_operation_is_counted_once() {
        let problem = Problem::new(ErrorCode::StateNotAllowed, "the guest is not running");
        let mut operations = OperationCounts::default();
        assert_eq!(operations.all().count(), 9);

        operations.begin(Operation::Snapshot, None);
        // A second snapshot is refused, and the first one continues.
        operations.begin(Operation::Snapshot, Some(&problem));
        operations.end(None);
        // The end of a crash dump.
        operations.end(None);
        operations.begin(Operation::Migration, None);
        operations.cancel();
        operations.cancel();
        operations.begin(Operation::Migration, None);
        operations.end(Some(&problem));
        operations.record(Operation::Fork, None);
        let expected = [
            ("snapshot completed", 1),
            ("snapshot failed", 1),
            ("fork completed", 1),
            ("migration failed", 1),
            ("migration cancelled", 1),
        ];
        assert_eq!(
            counts(&operations),
            expected.map(|(name, count)| (name.to_owned(), count))
        );
    }

    #[test]
    fn panics_are_counted_if_the_spec_requires_a_file() {
        let saves = PanicSaves {
            completed: 1,
            failed: 2,
            cancelled: 3,
        };
        let mut lifecycle = LifecycleSpec::default();
        assert_eq!(counts_at_panics(&lifecycle, saves), []);
        lifecycle.panic_snapshot = Some("/var/crash/web".into());
        let results = |operation| {
            [
                (operation, OperationResult::Completed, 1),
                (operation, OperationResult::Failed, 2),
                (operation, OperationResult::Cancelled, 3),
            ]
        };
        let expected = results(Operation::PanicSnapshot);
        assert_eq!(counts_at_panics(&lifecycle, saves), expected);
        lifecycle.panic_snapshot = None;
        lifecycle.panic_dump = Some("/var/crash/web.core".into());
        let expected = results(Operation::PanicDump);
        assert_eq!(counts_at_panics(&lifecycle, saves), expected);
    }
}
