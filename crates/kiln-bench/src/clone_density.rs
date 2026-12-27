//! Measures the host memory of 50 clones of one idle guest with 1 GiB.
//!
//! Every VMM can restore the clones from a snapshot. Kiln can also fork them from a running VM.
//! Published figures for many VMs use different definitions of memory, so this metric reports the
//! usual ones side by side:
//!
//! - the total RSS counts a shared page once for each process that maps it;
//! - the total PSS counts a shared page once;
//! - the private memory of a clone is what the host regains when the clone ends, without the
//!   memory of the kernel;
//! - the total host memory, from a control group, includes the page tables and all other memory of
//!   the kernel, but not the page cache of the snapshot.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;
use std::{io, thread};

use thiserror::Error;

use crate::fork_children::ForkChildren;
use crate::forkable_parent::{ForkError, MemoryUse, Parent};
use crate::guest::Launcher;
use crate::memory_group::{MemoryGroup, MemoryGroupError};
use crate::process_memory::Footprint;
use crate::quantity::Quantity;
use crate::series::Series;
use crate::snapshot_clones::{CloneError, SnapshotClones};
use crate::vmm::{GuestSize, Vmm};

/// The number of clones.
const CLONES: u32 = 50;

/// The guest that is cloned.
const GUEST: GuestSize = GuestSize {
    vcpus: 1,
    memory_mib: 1024,
};

/// The idle time of the clones before the measurement.
const SETTLING_TIME: Duration = Duration::from_secs(3);

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum CloneDensityError {
    /// The clones could not be restored.
    #[error(transparent)]
    Restore(#[from] CloneError),
    /// The clones could not be forked.
    #[error(transparent)]
    Fork(#[from] ForkError),
    /// The control group could not be read.
    #[error(transparent)]
    Group(#[from] MemoryGroupError),
    /// The memory of a clone could not be read.
    #[error("{}: {source}", process.display())]
    Process {
        /// The directory of the process under `/proc`.
        process: PathBuf,
        /// The error of the operating system.
        source: io::Error,
    },
    /// The control group has another number of processes than clones.
    #[error("{count} processes run the {CLONES} clones")]
    ProcessCount {
        /// The number of processes.
        count: usize,
    },
}

/// Measures restored clones of all VMMs, and forked clones of Kiln.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, CloneDensityError> {
    let restored = [
        Quantity::mebibytes("50 restored clones of an idle 1 GiB guest: total RSS"),
        Quantity::mebibytes("50 restored clones of an idle 1 GiB guest: total PSS"),
        Quantity::mebibytes("50 restored clones of an idle 1 GiB guest: private memory per clone"),
        Quantity::mebibytes("50 restored clones of an idle 1 GiB guest: total host memory"),
    ];
    let forked = [
        Quantity::mebibytes("50 forked clones of an idle 1 GiB guest: total RSS"),
        Quantity::mebibytes("50 forked clones of an idle 1 GiB guest: total PSS"),
        Quantity::mebibytes("50 forked clones of an idle 1 GiB guest: private memory per clone"),
        Quantity::mebibytes("50 forked clones of an idle 1 GiB guest: total host memory"),
    ];
    let restored = Series::interleaved(restored, vmms, runs, |vmm| {
        let clones = SnapshotClones::restore(launcher, vmm, GUEST, CLONES)?;
        thread::sleep(SETTLING_TIME);
        memory_of_clones(&clones.group, &BTreeSet::new(), 0.0)
    })?;
    let forking: Vec<_> = vmms.iter().copied().filter(|vmm| vmm.can_fork()).collect();
    let forked = Series::interleaved(forked, &forking, runs, |_| {
        let parent = Parent::boot(launcher, GUEST, MemoryUse::Idle)?;
        let parent_processes = parent.group.processes()?;
        let used_by_parent = parent.group.used_mib()?;
        let children = ForkChildren::fork(&parent, CLONES)?;
        children.wait_until_answering()?;
        thread::sleep(SETTLING_TIME);
        memory_of_clones(&parent.group, &parent_processes, used_by_parent)
    })?;
    let series = restored.into_iter().chain(forked);
    // The forks have no results if Kiln is not among the VMMs.
    Ok(series.filter(|series| !series.results.is_empty()).collect())
}

/// Returns the total RSS, the total PSS, the private memory per clone and the total host memory of
/// the clones in a control group, in MiB. `others` are the processes in the group that are not
/// clones, and `used_by_others` is their host memory in MiB.
fn memory_of_clones(
    group: &MemoryGroup,
    others: &BTreeSet<PathBuf>,
    used_by_others: f64,
) -> Result<[f64; 4], CloneDensityError> {
    let processes = group.processes()?;
    let clones: Vec<_> = processes.difference(others).collect();
    if clones.len() != usize::try_from(CLONES).unwrap_or(usize::MAX) {
        return Err(CloneDensityError::ProcessCount {
            count: clones.len(),
        });
    }
    let mut total = Footprint::default();
    for process in clones {
        let footprint = Footprint::of(process).map_err(|source| CloneDensityError::Process {
            process: process.clone(),
            source,
        })?;
        total += footprint;
    }
    Ok([
        total.resident_mib,
        total.proportional_mib,
        total.private_mib / f64::from(CLONES),
        group.used_mib()? - used_by_others,
    ])
}
