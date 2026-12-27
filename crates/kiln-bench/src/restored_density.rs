//! Host memory of each guest of several that were restored from one snapshot.
//!
//! A VMM can share the pages that the guests only read, or keep a copy for each guest. The page
//! cache of the snapshot is not included, because it exists only once regardless of the number of
//! guests.

use std::thread;
use std::time::Duration;

use crate::guest::Launcher;
use crate::quantity::Quantity;
use crate::series::Series;
use crate::snapshot_clones::{CloneError, SnapshotClones};
use crate::vmm::{GuestSize, Vmm};

/// The number of guests.
const GUESTS: u32 = 10;

/// The idle time before the measurement.
const SETTLING_TIME: Duration = Duration::from_secs(3);

/// Measures the host memory of each guest, in MiB. All guests have answered once and are idle.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, CloneError> {
    let memory = Quantity::mebibytes("Memory for each of 10 guests restored from one snapshot");
    let series = Series::interleaved([memory], vmms, runs, |vmm| {
        let clones = SnapshotClones::restore(launcher, vmm, GuestSize::DEFAULT, GUESTS)?;
        thread::sleep(SETTLING_TIME);
        Ok::<_, CloneError>([clones.group.used_mib()? / f64::from(GUESTS)])
    })?;
    Ok(series.into())
}
