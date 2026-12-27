//! Throughput and latency of a file in a shared directory of the host.
//!
//! Cloud Hypervisor requires a separate file server, `virtiofsd`, which runs on the CPUs of the
//! VMMs. Firecracker has no shared directories.

use std::path::Path;
use std::time::Duration;
use std::{io, thread};

use thiserror::Error;

use crate::control::{Attachments, ControlError, ControlledVmm, Share};
use crate::fio::{self, FioError};
use crate::guest::Launcher;
use crate::memory_file::{MemoryFile, MemoryFileError};
use crate::quantity::Quantity;
use crate::scoped_process::ScopedProcess;
use crate::scratch::{ScratchDirectory, ScratchError};
use crate::series::Series;
use crate::vmm::{GuestSize, Vmm};

/// The command that mounts the shared directory in the guest.
const MOUNT: &str = "busybox mount -t virtiofs share0 /mnt";

/// The time limit for the mount.
const MOUNT_TIMEOUT: Duration = Duration::from_secs(5);

/// The time limit for the start of the file server, in steps of [`START_STEP`].
const START_STEPS: u32 = 500;

/// The time between two checks whether the file server has started.
const START_STEP: Duration = Duration::from_millis(10);

/// The quantity that each workload measures.
const QUANTITIES: [Quantity; fio::WORKLOADS.len()] = [
    Quantity::higher("Shared directory: 4k random read, QD1", "IOPS"),
    Quantity::higher("Shared directory: 4k random write, QD1", "IOPS"),
    Quantity::higher("Shared directory: 4k random read, QD32", "IOPS"),
    Quantity::higher("Shared directory: 4k random write, QD32", "IOPS"),
    Quantity::higher("Shared directory: 1M sequential read", "MiB/s"),
    Quantity::higher("Shared directory: 1M sequential write", "MiB/s"),
];

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum ShareError {
    /// The VMM or its guest failed.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The directory for the sockets could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
    /// The shared file could not be created.
    #[error(transparent)]
    File(#[from] MemoryFileError),
    /// A workload failed.
    #[error(transparent)]
    Workload(#[from] FioError),
    /// The file server could not be started.
    #[error("cannot start the file server of Cloud Hypervisor: {0}")]
    Server(#[source] io::Error),
}

/// Measures a shared directory of a guest of every VMM.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, ShareError> {
    let file = MemoryFile::create()?;
    let in_guest = format!("/mnt/{}", MemoryFile::NAME);
    let series = Series::interleaved(QUANTITIES, vmms, runs, |vmm| {
        let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
        let share = Share {
            directory: file.directory(),
            server_socket: &scratch.path().join("virtiofsd.sock"),
        };
        // The server exits after the VMM, because it is dropped later.
        let _server = match vmm {
            Vmm::CloudHypervisor => Some(start_server(launcher, share)?),
            Vmm::Kiln | Vmm::Firecracker => None,
        };
        let controlled = ControlledVmm::start_with_fast_devices(launcher, vmm, scratch.path())?;
        controlled.create(
            GuestSize::DEFAULT,
            Attachments {
                share: Some(share),
                ..Attachments::default()
            },
        )?;
        controlled.boot()?;
        controlled.wait_for_guest()?;
        controlled.run_in_guest(MOUNT, MOUNT_TIMEOUT)?;
        Ok::<_, ShareError>(fio::run_workloads(&controlled, vmm, &in_guest)?)
    })?;
    Ok(series.into())
}

/// Starts the file server of Cloud Hypervisor, and waits until it accepts connections.
fn start_server(launcher: &Launcher, share: Share<'_>) -> Result<ScopedProcess, ShareError> {
    let server = launcher.start_file_server(share.directory, share.server_socket);
    let server = server.map_err(ShareError::Server)?;
    wait_for(share.server_socket).map_err(ShareError::Server)?;
    Ok(server)
}

/// Waits until a socket exists. `virtiofsd` accepts only one connection, so the harness cannot
/// connect to it first.
fn wait_for(socket: &Path) -> io::Result<()> {
    for _ in 0..START_STEPS {
        if socket.exists() {
            return Ok(());
        }
        thread::sleep(START_STEP);
    }
    Err(io::ErrorKind::TimedOut.into())
}
