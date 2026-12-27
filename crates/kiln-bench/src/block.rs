//! Throughput and latency of a guest's disk.

use thiserror::Error;

use crate::control::{Attachments, ControlError, ControlledVmm};
use crate::fio::{self, FioError};
use crate::guest::Launcher;
use crate::memory_file::{MemoryFile, MemoryFileError};
use crate::quantity::Quantity;
use crate::scratch::{ScratchDirectory, ScratchError};
use crate::series::Series;
use crate::vmm::{GuestSize, Vmm};

/// The device name of the disk in the guest. The root file system is the first disk.
const GUEST_DEVICE: &str = "/dev/vdb";

/// The quantity that each workload measures.
const QUANTITIES: [Quantity; fio::WORKLOADS.len()] = [
    Quantity::higher("Block: 4k random read, QD1", "IOPS"),
    Quantity::higher("Block: 4k random write, QD1", "IOPS"),
    Quantity::higher("Block: 4k random read, QD32", "IOPS"),
    Quantity::higher("Block: 4k random write, QD32", "IOPS"),
    Quantity::higher("Block: 1M sequential read", "MiB/s"),
    Quantity::higher("Block: 1M sequential write", "MiB/s"),
];

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum BlockError {
    /// The VMM or its guest failed.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The directory for the sockets could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
    /// The disk could not be created.
    #[error(transparent)]
    Disk(#[from] MemoryFileError),
    /// A workload failed.
    #[error(transparent)]
    Workload(#[from] FioError),
}

/// Measures the disk of a guest of every VMM.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, BlockError> {
    let disk = MemoryFile::create()?;
    let series = Series::interleaved(QUANTITIES, vmms, runs, |vmm| {
        let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
        let controlled = ControlledVmm::start_with_fast_devices(launcher, vmm, scratch.path())?;
        controlled.create(
            GuestSize::DEFAULT,
            Attachments {
                data_disk: Some(&disk.path()),
                ..Attachments::default()
            },
        )?;
        controlled.boot()?;
        controlled.wait_for_guest()?;
        Ok::<_, BlockError>(fio::run_workloads(&controlled, vmm, GUEST_DEVICE)?)
    })?;
    Ok(series.into())
}
