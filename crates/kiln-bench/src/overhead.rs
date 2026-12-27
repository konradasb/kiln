//! Memory overhead of a VM in addition to its guest memory.
//!
//! The overhead is the proportional set size (PSS) of the VMM process without the guest memory, for
//! an idle guest. Kernel memory for the VM, such as its page tables, belongs to no process and is
//! not included. The density benchmark includes it.

use std::path::PathBuf;
use std::time::Duration;
use std::{fs, io, thread};

use thiserror::Error;

use crate::guest::{BootError, Launcher};
use crate::process_memory::overhead_mib;
use crate::quantity::Quantity;
use crate::series::Series;
use crate::vmm::{GuestSize, Vmm};

/// The time after which a guest counts as idle. Kiln releases the memory that only the start
/// requires after two seconds, and most VMs run for longer.
const SETTLING_TIME: Duration = Duration::from_secs(3);

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum OverheadError {
    /// The guest did not boot.
    #[error(transparent)]
    Boot(#[from] BootError),
    /// The memory map could not be read.
    #[error("{}: {source}", path.display())]
    Unreadable {
        /// The path of the memory map.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// No mapping is large enough for the guest memory, so the result would include it.
    #[error("no mapping of {} is large enough for the guest memory", vmm.name())]
    NoGuestMemory {
        /// The VMM.
        vmm: Vmm,
    },
}

/// Measures the overhead of every VMM, in MiB.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, OverheadError> {
    let size = GuestSize::DEFAULT;
    let series = Series::interleaved(
        [Quantity::mebibytes("Memory overhead per VM")],
        vmms,
        runs,
        |vmm| {
            let guest = launcher.boot(vmm, size)?;
            thread::sleep(SETTLING_TIME);
            let path = guest.process_directory().join("smaps");
            let map = fs::read_to_string(&path)
                .map_err(|source| OverheadError::Unreadable { path, source })?;
            let overhead = overhead_mib(&map, size).ok_or(OverheadError::NoGuestMemory { vmm })?;
            Ok::<_, OverheadError>([overhead])
        },
    )?;
    Ok(series.into())
}
