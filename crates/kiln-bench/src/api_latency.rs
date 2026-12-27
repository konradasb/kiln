//! Latency of the basic API calls.
//!
//! The VMMs divide the work differently: Kiln creates the VM in `create`, and the others in `boot`.
//! The sum of the two calls is therefore a metric as well.
//!
//! The calls go to a VMM that has already started. Work that a VMM does before the first call is
//! not included, so the time from the start of the process is a separate metric, measured with
//! another VMM process.

use std::time::Instant;

use thiserror::Error;

use crate::control::{Attachments, ControlError, ControlledVmm, settle};
use crate::guest::Launcher;
use crate::quantity::Quantity;
use crate::scratch::{ScratchDirectory, ScratchError};
use crate::series::Series;
use crate::vmm::{GuestSize, Vmm};

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum ApiLatencyError {
    /// A call failed.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The directory for the sockets could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
}

/// Measures the calls of every VMM, in milliseconds. The creation of a guest is a single sample,
/// regardless of the number of calls that a VMM requires.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, ApiLatencyError> {
    let metrics = [
        "API: create",
        "API: boot",
        "API: create and boot",
        "API: pause",
        "API: resume",
        "API: VMM start to guest started",
    ];
    let series = Series::interleaved(metrics.map(Quantity::milliseconds), vmms, runs, |vmm| {
        let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
        let controlled = ControlledVmm::start(launcher, vmm, scratch.path())?;
        settle();
        let create =
            milliseconds(|| controlled.create(GuestSize::DEFAULT, Attachments::default()))?;
        let boot = milliseconds(|| controlled.boot())?;
        controlled.wait_for_guest()?;
        let pause = milliseconds(|| controlled.pause())?;
        let resume = milliseconds(|| controlled.resume())?;
        drop(controlled);
        settle();
        let from_start = start_guest(launcher, vmm, &scratch)?;
        Ok::<_, ApiLatencyError>([create, boot, create + boot, pause, resume, from_start])
    })?;
    Ok(series.into())
}

/// Starts a VMM, and a guest as soon as the VMM accepts requests. Returns the time from the start
/// of the process to the response that confirms the start of the guest, in milliseconds.
fn start_guest(
    launcher: &Launcher,
    vmm: Vmm,
    scratch: &ScratchDirectory,
) -> Result<f64, ApiLatencyError> {
    let started = Instant::now();
    let controlled = ControlledVmm::start(launcher, vmm, scratch.path())?;
    controlled.create(GuestSize::DEFAULT, Attachments::default())?;
    controlled.boot()?;
    // The measurement does not include the end of the VMM.
    Ok(started.elapsed().as_secs_f64() * 1000.0)
}

/// Makes a call and returns its duration in milliseconds.
pub(crate) fn milliseconds<E>(call: impl FnOnce() -> Result<(), E>) -> Result<f64, E> {
    let started = Instant::now();
    call()?;
    Ok(started.elapsed().as_secs_f64() * 1000.0)
}
