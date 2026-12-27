//! Cold boot time: from the start of the VMM to the marker that the guest's init writes to the
//! serial console.

use crate::guest::{BootError, Launcher};
use crate::quantity::Quantity;
use crate::series::Series;
use crate::vmm::{GuestSize, Vmm};

/// Measures the cold boot of every VMM, in milliseconds.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, BootError> {
    let series = Series::interleaved([Quantity::milliseconds("Cold boot")], vmms, runs, |vmm| {
        let guest = launcher.boot(vmm, GuestSize::DEFAULT)?;
        Ok::<_, BootError>([guest.boot_time().as_secs_f64() * 1000.0])
    })?;
    Ok(series.into())
}
