//! Pause of a guest during a snapshot.
//!
//! The VMMs differ in the work that they do during the pause, and in who requests it. Kiln copies
//! most of the memory while the guest runs, and pauses the guest itself. The other VMMs only save a
//! paused guest, so the harness pauses and resumes it. The measurement is therefore external: the
//! harness pings the guest continuously, and the result is the longest time between two answers.
//!
//! Without a snapshot, this time is less than one millisecond on an idle host.

use std::panic::resume_unwind;
use std::thread;
use std::time::Duration;

use thiserror::Error;

use crate::control::{Attachments, ControlError, ControlledVmm};
use crate::guest::Launcher;
use crate::quantity::Quantity;
use crate::scratch::{ScratchDirectory, ScratchError};
use crate::series::Series;
use crate::vmm::{GuestSize, Vmm};

/// The command with which the guest uses 200 MiB of its memory. The data is random, because Kiln
/// does not write zeros to a snapshot.
const USE_MEMORY: &str = "dd if=/dev/urandom of=/tmp/used bs=1M count=200";

/// The time limit of this command.
const GUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum SnapshotPauseError {
    /// The VMM or its guest failed.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The directory for the snapshot could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
}

/// Measures the longest time without an answer from a guest that has used 200 of its 512 MiB, in
/// milliseconds.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, SnapshotPauseError> {
    let pause = Quantity::milliseconds("Guest pause for a snapshot, 512 MiB");
    let series = Series::interleaved([pause], vmms, runs, |vmm| {
        let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
        let directory = scratch.create_subdirectory("snapshot")?;
        let controlled = ControlledVmm::start(launcher, vmm, scratch.path())?;
        controlled.create(GuestSize::DEFAULT, Attachments::default())?;
        controlled.boot()?;
        controlled.wait_for_guest()?;
        controlled.run_in_guest(USE_MEMORY, GUEST_TIMEOUT)?;
        let target = controlled.prepare_snapshot(&directory, None)?;
        let silence = thread::scope(|scope| {
            let snapshot = scope.spawn(|| controlled.snapshot_running_guest(&target));
            let silence = controlled.longest_silence(|| snapshot.is_finished());
            let snapshot = snapshot.join().unwrap_or_else(|panic| resume_unwind(panic));
            // A failed snapshot can leave the guest paused, so its error takes precedence over the
            // missing answer.
            snapshot.and(silence)
        })?;
        Ok::<_, SnapshotPauseError>([silence.as_secs_f64() * 1000.0])
    })?;
    Ok(series.into())
}
