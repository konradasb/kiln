//! Rate at which many guests start concurrently.

use std::thread;
use std::time::Instant;

use crate::guest::{BootError, Launcher};
use crate::quantity::Quantity;
use crate::series::Series;
use crate::vmm::{GuestSize, Vmm};

/// The number of guests. It is several times the number of CPUs of the VMMs, so that the guests
/// compete for CPU time.
const GUESTS: u32 = 16;

/// Measures the number of guests of every VMM that boot per second, from the start of the first VMM
/// to the last marker.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, BootError> {
    let rate = Quantity::higher("Concurrent launch: 16 guests of 128 MiB", "VMs/s");
    let series = Series::interleaved([rate], vmms, runs, |vmm| {
        let started = Instant::now();
        // The guests run until all have booted, so that their termination does not slow down the
        // others.
        let guests = thread::scope(|scope| {
            let threads: Vec<_> = (0..GUESTS)
                .map(|_| scope.spawn(|| launcher.boot(vmm, GuestSize::SMALL)))
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap_or(Err(BootError::Panicked)))
                .collect::<Result<Vec<_>, _>>()
        })?;
        let elapsed = started.elapsed();
        drop(guests);
        Ok::<_, BootError>([f64::from(GUESTS) / elapsed.as_secs_f64()])
    })?;
    Ok(series.into())
}
