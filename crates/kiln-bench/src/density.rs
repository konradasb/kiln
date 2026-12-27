//! Number of idle guests that fit in a fixed amount of memory.
//!
//! The benchmark boots guests one after another, and keeps them running, until the host memory in
//! use exceeds the budget. The count includes the VMM processes, the touched guest memory, and the
//! kernel memory for both. The last guest counts in proportion to the part that fits, because whole
//! guests are too coarse to distinguish the VMMs.

use thiserror::Error;

use crate::guest::{BootError, Launcher, RunningGuest};
use crate::memory_group::{MemoryGroup, MemoryGroupError};
use crate::quantity::Quantity;
use crate::series::Series;
use crate::vmm::{GuestSize, Vmm};

/// The budget in MiB. It is small compared with the free memory of the host, and large compared
/// with a single guest.
const BUDGET_MIB: f64 = 1024.0;

/// The maximum number of guests, in case the memory accounting fails.
const MOST_GUESTS: u32 = 200;

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum DensityError {
    /// A guest did not boot.
    #[error(transparent)]
    Boot(#[from] BootError),
    /// The host memory could not be read.
    #[error(transparent)]
    Memory(#[from] MemoryGroupError),
    /// The guests did not exhaust the budget, so the accounting is incomplete.
    #[error("{MOST_GUESTS} guests of {} did not exhaust the memory budget", vmm.name())]
    Uncounted {
        /// The VMM.
        vmm: Vmm,
    },
}

/// Measures the number of guests of every VMM within the budget.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, DensityError> {
    let density = Quantity::higher("Density: idle 128 MiB guests in 1 GiB", "guests");
    let series = Series::interleaved([density], vmms, runs, |vmm| {
        // The group is declared before the guests, so that it is dropped after them.
        let group = MemoryGroup::create()?;
        let mut guests: Vec<RunningGuest> = Vec::new();
        let mut used_before = group.used_mib()?;
        for fitting in 0..MOST_GUESTS {
            guests.push(launcher.boot_in(&group, vmm, GuestSize::SMALL)?);
            let used = group.used_mib()?;
            if used > BUDGET_MIB {
                let part = (BUDGET_MIB - used_before) / (used - used_before);
                return Ok([f64::from(fitting) + part]);
            }
            used_before = used;
        }
        Err(DensityError::Uncounted { vmm })
    })?;
    Ok(series.into())
}
