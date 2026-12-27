//! Simultaneous restores in jails, as a host for untrusted guests would do.
//!
//! Every guest has its own user, network namespace, tap device and control group, as recommended in
//! `docs/jail.md`. A host can prepare the jailed processes before it receives requests, so their
//! start and the restore of the guests are separate measurements.
//!
//! Only Kiln is measured. Firecracker has a jailer, but the harness would have to prepare its root
//! directories differently, and Cloud Hypervisor has none.

use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use crate::control::{Attachments, ControlledVmm};
use crate::fleet::FleetError;
use crate::guest::Launcher;
use crate::jails::Jails;
use crate::network_namespace::{NetworkNamespace, TAP};
use crate::open_files;
use crate::quantity::Quantity;
use crate::scratch::ScratchDirectory;
use crate::series::Series;
use crate::snapshot::IDLE_TIME;
use crate::statistics;
use crate::vmm::{GuestSize, Vmm};

/// The time until the resources of the ended guests are free again.
const SETTLING_TIME: Duration = Duration::from_millis(500);

/// A number of guests that are restored at the same time, and what is measured.
struct Burst {
    /// The number of guests.
    guests: usize,
    /// The median start time of a jail, the median and the 99th percentile of the restore time, and
    /// the rate of the restores.
    quantities: [Quantity; 4],
}

/// The bursts, in ascending order.
const BURSTS: [Burst; 4] = [
    Burst {
        guests: 1,
        quantities: [
            Quantity::milliseconds("Start of 1 jail until its API answers"),
            Quantity::milliseconds("Restore in a jail until the guest answers, 1 at once: median"),
            Quantity::milliseconds("Restore in a jail until the guest answers, 1 at once: p99"),
            Quantity::higher("Restores in jails, 1 at once", "VMs/s"),
        ],
    },
    Burst {
        guests: 10,
        quantities: [
            Quantity::milliseconds("Start of 10 jails until the API answers: median"),
            Quantity::milliseconds("Restore in a jail until the guest answers, 10 at once: median"),
            Quantity::milliseconds("Restore in a jail until the guest answers, 10 at once: p99"),
            Quantity::higher("Restores in jails, 10 at once", "VMs/s"),
        ],
    },
    Burst {
        guests: 100,
        quantities: [
            Quantity::milliseconds("Start of 100 jails until the API answers: median"),
            Quantity::milliseconds(
                "Restore in a jail until the guest answers, 100 at once: median",
            ),
            Quantity::milliseconds("Restore in a jail until the guest answers, 100 at once: p99"),
            Quantity::higher("Restores in jails, 100 at once", "VMs/s"),
        ],
    },
    Burst {
        guests: 500,
        quantities: [
            Quantity::milliseconds("Start of 500 jails until the API answers: median"),
            Quantity::milliseconds(
                "Restore in a jail until the guest answers, 500 at once: median",
            ),
            Quantity::milliseconds("Restore in a jail until the guest answers, 500 at once: p99"),
            Quantity::higher("Restores in jails, 500 at once", "VMs/s"),
        ],
    },
];

/// Measures the restores of all bursts. The jails are prepared once, because their network
/// namespaces take longer to create and to remove than the guests need to start.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, FleetError> {
    open_files::raise_limit().map_err(FleetError::OpenFiles)?;
    let most = BURSTS.iter().map(|burst| burst.guests).max().unwrap_or(0);
    let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
    let jails = prepare(launcher, &scratch, most)?;
    let mut series = Vec::new();
    for burst in BURSTS {
        series.extend(Series::interleaved(burst.quantities, vmms, runs, |_| {
            restore_at_once(launcher, &jails, burst.guests)
        })?);
    }
    Ok(series)
}

/// Creates a snapshot of an idle guest with a network card, and jails that contain it.
fn prepare(
    launcher: &Launcher,
    scratch: &ScratchDirectory,
    count: usize,
) -> Result<Jails, FleetError> {
    let snapshot = scratch.create_subdirectory("snapshot")?;
    let sockets = scratch.create_subdirectory("sockets")?;
    // The tap device of this namespace has the same name as those of the jails.
    let namespace = NetworkNamespace::create()?;
    let guest = ControlledVmm::start_in(launcher, Vmm::Kiln, &sockets, &namespace)?;
    let attachments = Attachments {
        tap: Some(TAP),
        ..Attachments::default()
    };
    guest.create(GuestSize::DEFAULT, attachments)?;
    guest.boot()?;
    guest.wait_for_guest()?;
    thread::sleep(IDLE_TIME);
    guest.pause()?;
    let saved = guest.snapshot(&guest.prepare_snapshot(&snapshot, None)?)?;
    drop(guest);
    ControlledVmm::start_in(launcher, Vmm::Kiln, &sockets, &namespace)?
        .rehearse(&snapshot, &saved)?;
    drop(namespace);

    let mut files = vec![launcher.artifacts().root_filesystem().to_owned()];
    for file in fs::read_dir(&snapshot).map_err(FleetError::Files)? {
        files.push(file.map_err(FleetError::Files)?.path());
    }
    let directory = scratch.create_subdirectory("jails")?;
    Jails::prepare(&directory, &files, count).map_err(FleetError::Files)
}

/// Starts this number of jails at the same time, and then restores a guest in each of them at the
/// same time. Returns the quantities of a [`Burst`].
fn restore_at_once(
    launcher: &Launcher,
    jails: &Jails,
    count: usize,
) -> Result<[f64; 4], FleetError> {
    thread::sleep(SETTLING_TIME);
    let started = simultaneously(0..count, |number| {
        jails.start(launcher, number).map_err(FleetError::from)
    })?;
    let (starts, vmms): (Vec<_>, Vec<_>) = started.into_iter().unzip();
    let begin = Instant::now();
    let completed = simultaneously(vmms, |vmm| {
        vmm.restore_in_jail()?;
        vmm.wait_for_guest()?;
        Ok(vmm)
    })?;
    let elapsed = begin.elapsed();
    let (restores, guests): (Vec<_>, Vec<_>) = completed.into_iter().unzip();
    simultaneously(guests, |guest| {
        drop(guest);
        Ok(())
    })?;
    let starts = statistics::sorted_milliseconds(&starts);
    let restores = statistics::sorted_milliseconds(&restores);
    let guests = u32::try_from(count).unwrap_or(u32::MAX);
    Ok([
        statistics::percentile(&starts, 50),
        statistics::percentile(&restores, 50),
        statistics::percentile(&restores, 99),
        f64::from(guests) / elapsed.as_secs_f64(),
    ])
}

/// Performs an action on every item at the same time, in a thread each. Returns the results with
/// their durations.
fn simultaneously<T: Send, R: Send>(
    items: impl IntoIterator<Item = T>,
    action: impl Fn(T) -> Result<R, FleetError> + Sync,
) -> Result<Vec<(Duration, R)>, FleetError> {
    let action = &action;
    thread::scope(|scope| {
        let threads: Vec<_> = items
            .into_iter()
            .map(|item| {
                scope.spawn(move || {
                    let started = Instant::now();
                    let result = action(item)?;
                    Ok((started.elapsed(), result))
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap_or(Err(FleetError::Panicked)))
            .collect()
    })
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
    fn guests_are_restored_in_several_jails() {
        let directory = env::var_os("KILN_LAB_DIRECTORY").map_or_else(PathBuf::new, PathBuf::from);
        let artifacts = Artifacts::in_directory(&directory);
        let cpus = CpuPlan::new(vec![1], vec![2, 3]);
        let launcher = Launcher::new(artifacts, cpus, directory);
        let scratch = ScratchDirectory::create(launcher.scratch_parent()).unwrap();
        let jails = prepare(&launcher, &scratch, 8).unwrap();
        for count in [1, 8, 8] {
            let [start, median, slowest, rate] = restore_at_once(&launcher, &jails, count).unwrap();
            println!("{count}: {start} ms, {median} ms, {slowest} ms, {rate} VMs/s");
            assert!(start > 0.0 && median > 0.0 && slowest >= median && rate > 0.0);
        }
    }
}
