//! Latency of snapshots and restores.
//!
//! A snapshot is complete once it is durable. Kiln and Firecracker respond when the files are
//! durable. Cloud Hypervisor leaves this to its caller, so the harness syncs the files. The harness
//! also syncs the directory: before the pause for Kiln, which receives open files, and at the end
//! for the VMMs that create the files themselves.
//!
//! A restore is measured with the snapshot in the page cache, in a VMM that is already running.
//! This corresponds to the start of many guests from one snapshot.
//!
//! Work that a VMM does before the request is not included. The time from the start of the process
//! is therefore a separate metric, measured with another restore.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{io, thread};

use thiserror::Error;

use crate::control::{Attachments, Changes, ControlError, ControlledVmm, TakenSnapshot, settle};
use crate::guest::Launcher;
use crate::quantity::Quantity;
use crate::scratch::{ScratchDirectory, ScratchError};
use crate::series::Series;
use crate::vmm::{GuestSize, Vmm};

/// The idle time of a guest before a snapshot.
///
/// The guest kernel defers part of its work after boot by up to 20 ms. If this work is still
/// pending in the snapshot, every restored guest repeats it (decision 0180), and writes to up to 3
/// MiB more of its memory.
pub(crate) const IDLE_TIME: Duration = Duration::from_secs(1);

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum SnapshotError {
    /// The VMM or its guest failed.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The directory for the snapshot could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
    /// The snapshot could not be made durable.
    #[error("cannot sync {}: {source}", path.display())]
    Sync {
        /// The path of the file or directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
}

/// Measures snapshots of a guest with `memory_mib` of memory, in milliseconds. `metrics` contains
/// the names of five quantities: the API call that writes a snapshot, the complete creation of a
/// snapshot, the restore until the guest runs, the restore until it answers, and the time from the
/// start of a VMM until a restored guest answers.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
    memory_mib: u32,
    metrics: [&'static str; 5],
) -> Result<Vec<Series>, SnapshotError> {
    let size = GuestSize {
        memory_mib,
        ..GuestSize::DEFAULT
    };
    let series = Series::interleaved(metrics.map(Quantity::milliseconds), vmms, runs, |vmm| {
        let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
        let ([call, create], snapshot) = create_snapshot(launcher, vmm, size, &scratch)?;
        ControlledVmm::start(launcher, vmm, scratch.path())?
            .rehearse(&scratch.path().join("snapshot"), &snapshot)?;
        let [running, answering] = restore_snapshot(launcher, vmm, &scratch)?;
        let from_start = start_from_snapshot(launcher, vmm, &scratch)?;
        Ok::<_, SnapshotError>([call, create, running, answering, from_start])
    })?;
    Ok(series.into())
}

/// Measures an incremental snapshot of an idle guest, in milliseconds, from the request to pause
/// the guest until the snapshot is durable.
pub(crate) fn measure_incremental(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, SnapshotError> {
    let create = Quantity::milliseconds("Incremental snapshot create, 512 MiB");
    let series = Series::interleaved([create], vmms, runs, |vmm| {
        let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
        let attachments = Attachments {
            changes: Changes::Tracked,
            ..Attachments::default()
        };
        let controlled = ControlledVmm::start(launcher, vmm, scratch.path())?;
        controlled.create(GuestSize::DEFAULT, attachments)?;
        controlled.boot()?;
        controlled.wait_for_guest()?;
        controlled.pause()?;
        let first = scratch.create_subdirectory("first")?;
        let first = controlled.snapshot(&controlled.prepare_snapshot(&first, None)?)?;
        controlled.resume()?;
        thread::sleep(IDLE_TIME);
        let directory = scratch.create_subdirectory("second")?;
        let target = controlled.prepare_snapshot(&directory, Some(&first))?;
        let started = Instant::now();
        controlled.pause()?;
        controlled.snapshot(&target)?;
        make_durable(vmm, &directory)?;
        Ok::<_, SnapshotError>([started.elapsed().as_secs_f64() * 1000.0])
    })?;
    Ok(series.into())
}

/// Boots a guest, creates a snapshot of it, and kills the guest. Returns the snapshot, the duration
/// of the call that writes it, and the time from the request to pause the guest until the snapshot
/// is durable.
fn create_snapshot(
    launcher: &Launcher,
    vmm: Vmm,
    size: GuestSize,
    scratch: &ScratchDirectory,
) -> Result<([f64; 2], TakenSnapshot), SnapshotError> {
    let directory = scratch.create_subdirectory("snapshot")?;
    let controlled = ControlledVmm::start(launcher, vmm, scratch.path())?;
    controlled.create(size, Attachments::default())?;
    controlled.boot()?;
    controlled.wait_for_guest()?;
    thread::sleep(IDLE_TIME);
    let target = controlled.prepare_snapshot(&directory, None)?;
    let started = Instant::now();
    controlled.pause()?;
    let request = Instant::now();
    let snapshot = controlled.snapshot(&target)?;
    let call = request.elapsed();
    make_durable(vmm, &directory)?;
    let times = [call, started.elapsed()].map(|time| time.as_secs_f64() * 1000.0);
    Ok((times, snapshot))
}

/// Restores the snapshot in a VMM that is already running. Returns the time from the request until
/// the VMM confirms that the guest runs, and until the guest answers on vsock.
fn restore_snapshot(
    launcher: &Launcher,
    vmm: Vmm,
    scratch: &ScratchDirectory,
) -> Result<[f64; 2], SnapshotError> {
    let controlled = ControlledVmm::start(launcher, vmm, scratch.path())?;
    settle();
    let started = Instant::now();
    controlled.restore(&scratch.path().join("snapshot"))?;
    let running = started.elapsed();
    controlled.wait_for_guest()?;
    let answering = started.elapsed();
    Ok([running, answering].map(|elapsed| elapsed.as_secs_f64() * 1000.0))
}

/// Restores the snapshot in a new VMM as soon as the VMM accepts requests. Returns the time from
/// the start of the process until the guest answers on vsock.
fn start_from_snapshot(
    launcher: &Launcher,
    vmm: Vmm,
    scratch: &ScratchDirectory,
) -> Result<f64, SnapshotError> {
    let started = Instant::now();
    let controlled = ControlledVmm::start(launcher, vmm, scratch.path())?;
    controlled.restore(&scratch.path().join("snapshot"))?;
    controlled.wait_for_guest()?;
    Ok(started.elapsed().as_secs_f64() * 1000.0)
}

/// Makes the files of a snapshot durable, unless the VMM has already done so.
fn make_durable(vmm: Vmm, directory: &Path) -> Result<(), SnapshotError> {
    let failed = |path: &Path, source| SnapshotError::Sync {
        path: path.to_owned(),
        source,
    };
    // A redundant sync would cost a flush of the disk for each file.
    if vmm == Vmm::Kiln {
        return Ok(());
    }
    if vmm == Vmm::CloudHypervisor {
        let entries = fs::read_dir(directory).map_err(|source| failed(directory, source))?;
        for entry in entries {
            let path = entry.map_err(|source| failed(directory, source))?.path();
            File::open(&path)
                .and_then(|file| kiln_file_sync::sync_all(&file))
                .map_err(|source| failed(&path, source))?;
        }
    }
    File::open(directory)
        .and_then(|file| kiln_file_sync::sync_all(&file))
        .map_err(|source| failed(directory, source))
}
