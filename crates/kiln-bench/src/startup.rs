//! Startup time of a VMM: from its `exec` to the first instruction of its guest.
//!
//! The host kernel records both events, so the measurement is the same for every VMM and requires
//! no cooperation. Cold boots are measured in separate runs, because the trace of VM entries slows
//! down the guest.

use std::io;

use thiserror::Error;

use crate::guest::{BootError, Launcher};
use crate::quantity::Quantity;
use crate::series::Series;
use crate::trace::{self, KernelTrace};
use crate::vmm::{GuestSize, Vmm};

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum StartupError {
    /// The guest did not boot.
    #[error(transparent)]
    Boot(#[from] BootError),
    /// Kernel tracing is not available.
    #[error("cannot trace the host kernel: {0}")]
    Trace(#[from] io::Error),
    /// The trace does not contain the expected events.
    #[error("the trace of {} does not contain its start and a VM entry", vmm.name())]
    Incomplete {
        /// The VMM.
        vmm: Vmm,
    },
}

/// Measures the startup time of every VMM, in milliseconds.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, StartupError> {
    let trace = KernelTrace::start(&["sched/sched_process_exec", "kvm/kvm_entry"])?;
    let series = Series::interleaved([Quantity::milliseconds("VMM startup")], vmms, runs, |vmm| {
        trace.clear()?;
        let guest = launcher.boot(vmm, GuestSize::DEFAULT)?;
        let text = trace.read()?;
        let tasks = guest.process_directory().join("task");
        let program = launcher.artifacts().program(vmm);
        let seconds = trace::startup_seconds(&text, &program, |thread| tasks.join(thread).exists())
            .ok_or(StartupError::Incomplete { vmm })?;
        Ok::<_, StartupError>([seconds * 1000.0])
    })?;
    Ok(series.into())
}
