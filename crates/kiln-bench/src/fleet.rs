//! Start of 1,000 guests from one snapshot, as a host for sandboxes would do after a burst of
//! requests.
//!
//! The metrics with one guest measure the latency of a VMM on an idle host. Here, many starts
//! compete for the locks and the memory management of the host kernel, so a VMM that needs fewer
//! system calls and page faults also slows down the other VMs less.
//!
//! This metric needs a host with many CPUs and at least 64 GiB of memory. The VMMs can use all CPUs
//! that the options of the harness select.

use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::control::{ControlError, ControlledVmm, SnapshotClone};
use crate::guest::Launcher;
use crate::host::{self, HostError};
use crate::network_namespace::NetworkError;
use crate::open_files;
use crate::quantity::Quantity;
use crate::scratch::{ScratchDirectory, ScratchError};
use crate::series::Series;
use crate::snapshot_clones::{self, CloneError};
use crate::statistics;
use crate::vmm::{GuestSize, Vmm};

/// The fleet of the published metric.
const FLEET: Fleet = Fleet {
    guests: 1000,
    concurrent: 100,
};

/// The time until the memory of the ended guests is free again.
const SETTLING_TIME: Duration = Duration::from_secs(1);

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum FleetError {
    /// The snapshot could not be created.
    #[error(transparent)]
    Snapshot(#[from] CloneError),
    /// A guest could not be started.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// A directory could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
    /// The limit of open files could not be raised.
    #[error("cannot raise the limit of open files: {0}")]
    OpenFiles(#[source] io::Error),
    /// A network namespace could not be created.
    #[error(transparent)]
    Network(#[from] NetworkError),
    /// The files or the network of a jail could not be prepared.
    #[error("cannot prepare the jails: {0}")]
    Files(#[source] io::Error),
    /// The free memory of the host could not be read.
    #[error(transparent)]
    Host(#[from] HostError),
    /// A thread of the harness panicked.
    #[error("a thread of the harness panicked")]
    Panicked,
}

/// The number of guests and of simultaneous starts.
#[derive(Clone, Copy, Debug)]
struct Fleet {
    /// The number of guests that run at the end.
    guests: u32,
    /// The number of guests that start at the same time.
    concurrent: u32,
}

/// Measures the start of 1,000 guests by every VMM, 100 at a time.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, FleetError> {
    open_files::raise_limit().map_err(FleetError::OpenFiles)?;
    let quantities = [
        Quantity::higher("1,000 guests from one snapshot, 100 at a time", "VMs/s"),
        Quantity::milliseconds("VMM start to restored guest answering, 100 at a time: median"),
        Quantity::milliseconds("VMM start to restored guest answering, 100 at a time: p99"),
        Quantity::mebibytes("Memory of the host for each of 1,000 guests from one snapshot"),
    ];
    let series = Series::interleaved(quantities, vmms, runs, |vmm| FLEET.start(launcher, vmm))?;
    Ok(series.into())
}

impl Fleet {
    /// Starts the guests, and ends them again. Returns the rate in VMs per second, the median and
    /// the 99th percentile of the latency in milliseconds, and the memory per guest in MiB.
    fn start(self, launcher: &Launcher, vmm: Vmm) -> Result<[f64; 4], FleetError> {
        let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
        let snapshot =
            snapshot_clones::rehearsed(launcher, vmm, GuestSize::DEFAULT, scratch.path())?;
        let clones = (0..self.guests)
            .map(|number| {
                let directory = scratch.create_subdirectory(&number.to_string())?;
                Ok(SnapshotClone::prepare(vmm, &snapshot, directory)?)
            })
            .collect::<Result<Vec<_>, FleetError>>()?;

        thread::sleep(SETTLING_TIME);
        let available = host::available_memory_mib()?;
        let started = Instant::now();
        let guests = self.start_concurrently(launcher, &clones)?;
        let elapsed = started.elapsed();
        let used = available - host::available_memory_mib()?;

        let latencies: Vec<_> = guests.iter().map(|guest| guest.latency).collect();
        let latencies = statistics::sorted_milliseconds(&latencies);
        self.end(guests);
        Ok([
            f64::from(self.guests) / elapsed.as_secs_f64(),
            statistics::percentile(&latencies, 50),
            statistics::percentile(&latencies, 99),
            used / f64::from(self.guests),
        ])
    }

    /// Starts all guests. Each of several threads starts one after another.
    fn start_concurrently<'a>(
        self,
        launcher: &'a Launcher,
        clones: &[SnapshotClone],
    ) -> Result<Vec<StartedGuest<'a>>, FleetError> {
        let next = AtomicU32::new(0);
        let start_in_order = || {
            let mut guests = Vec::new();
            while let Some(clone) = usize::try_from(next.fetch_add(1, Ordering::Relaxed))
                .ok()
                .and_then(|number| clones.get(number))
            {
                guests.push(StartedGuest::start(launcher, clone)?);
            }
            Ok::<_, FleetError>(guests)
        };
        let guests = thread::scope(|scope| {
            let threads: Vec<_> = (0..self.concurrent)
                .map(|_| scope.spawn(start_in_order))
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap_or(Err(FleetError::Panicked)))
                .collect::<Result<Vec<_>, _>>()
        })?;
        Ok(guests.into_iter().flatten().collect())
    }

    /// Ends the guests. A single thread would take several seconds for them.
    fn end(self, mut guests: Vec<StartedGuest<'_>>) {
        let share = guests
            .len()
            .div_ceil(self.concurrent.try_into().unwrap_or(1));
        thread::scope(|scope| {
            while !guests.is_empty() {
                let part = guests.split_off(guests.len().saturating_sub(share));
                scope.spawn(move || drop(part));
            }
        });
    }
}

/// A guest that has answered.
struct StartedGuest<'a> {
    /// The VMM, which is killed on drop.
    _vmm: ControlledVmm<'a>,
    /// The time from the start of the VMM to the answer.
    latency: Duration,
}

impl<'a> StartedGuest<'a> {
    /// Starts a VMM, restores the snapshot, and waits for an answer of the guest.
    fn start(launcher: &'a Launcher, clone: &SnapshotClone) -> Result<Self, ControlError> {
        let started = Instant::now();
        let vmm = ControlledVmm::start(launcher, clone.vmm, &clone.directory)?;
        vmm.restore_clone(clone)?;
        vmm.wait_for_guest()?;
        Ok(Self {
            latency: started.elapsed(),
            _vmm: vmm,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::path::PathBuf;

    use super::*;
    use crate::affinity::CpuPlan;
    use crate::vmm::Artifacts;

    #[test]
    #[ignore = "needs a lab host"]
    fn every_vmm_starts_guests_concurrently() {
        let directory = env::var_os("KILN_LAB_DIRECTORY").map_or_else(PathBuf::new, PathBuf::from);
        let artifacts = Artifacts::in_directory(&directory);
        let cpus = CpuPlan::new(vec![1], vec![2, 3]);
        let launcher = Launcher::new(artifacts, cpus, directory);
        let fleet = Fleet {
            guests: 12,
            concurrent: 4,
        };
        for vmm in [Vmm::Kiln, Vmm::Firecracker, Vmm::CloudHypervisor] {
            let [rate, median, slowest, memory] = fleet.start(&launcher, vmm).unwrap();
            println!("{vmm:?}: {rate} VMs/s, {median} ms, {slowest} ms, {memory} MiB");
            assert!(rate > 0.0 && median > 0.0 && slowest >= median);
        }
    }
}
