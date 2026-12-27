//! Guests that were restored from one snapshot.

use std::path::{Path, PathBuf};
use std::{fs, thread};

use thiserror::Error;

use crate::control::{Attachments, ControlError, ControlledVmm, TakenSnapshot};
use crate::guest::Launcher;
use crate::memory_group::{MemoryGroup, MemoryGroupError};
use crate::scratch::{ScratchDirectory, ScratchError};
use crate::snapshot::IDLE_TIME;
use crate::vmm::{GuestSize, Vmm};

/// The error of the creation of the guests.
#[derive(Debug, Error)]
pub(crate) enum CloneError {
    /// A VMM or its guest failed.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The directory for the snapshot could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
    /// The control group could not be used.
    #[error(transparent)]
    Group(#[from] MemoryGroupError),
}

/// Running guests that were restored from one snapshot. The fields are dropped in order: the guests
/// end before their control group and their files are removed.
pub(crate) struct SnapshotClones<'a> {
    /// The VMMs with the guests.
    _guests: Vec<ControlledVmm<'a>>,
    /// The control group of all VMMs.
    pub(crate) group: MemoryGroup,
    /// The directory with the snapshot.
    _scratch: ScratchDirectory,
}

impl<'a> SnapshotClones<'a> {
    /// Boots a guest, creates a snapshot of it, and restores the snapshot `count` times. Each guest
    /// has answered once.
    pub(crate) fn restore(
        launcher: &'a Launcher,
        vmm: Vmm,
        size: GuestSize,
        count: u32,
    ) -> Result<Self, CloneError> {
        let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
        let snapshot = rehearsed(launcher, vmm, size, scratch.path())?;
        let group = MemoryGroup::create()?;
        let mut guests = Vec::new();
        for _ in 0..count {
            // Each VMM replaces the sockets of the previous one, which are no longer needed.
            let guest = ControlledVmm::start_in_group(launcher, vmm, scratch.path(), &group)?;
            guest.restore(&snapshot)?;
            guest.wait_for_guest()?;
            guests.push(guest);
        }
        Ok(Self {
            _guests: guests,
            group,
            _scratch: scratch,
        })
    }
}

/// Boots a guest, creates a snapshot of it in `directory`, and restores the snapshot once. Returns
/// the path of the snapshot. All VMMs have ended.
pub(crate) fn rehearsed(
    launcher: &Launcher,
    vmm: Vmm,
    size: GuestSize,
    directory: &Path,
) -> Result<PathBuf, CloneError> {
    let snapshot = directory.join("snapshot");
    fs::create_dir(&snapshot).map_err(ControlError::SnapshotFile)?;
    let saved = save_guest(launcher, vmm, size, directory, &snapshot)?;
    ControlledVmm::start(launcher, vmm, directory)?.rehearse(&snapshot, &saved)?;
    Ok(snapshot)
}

/// Boots a guest, creates a snapshot of it while it is idle, and kills the guest.
fn save_guest(
    launcher: &Launcher,
    vmm: Vmm,
    size: GuestSize,
    directory: &Path,
    snapshot: &Path,
) -> Result<TakenSnapshot, ControlError> {
    let guest = ControlledVmm::start(launcher, vmm, directory)?;
    guest.create(size, Attachments::default())?;
    guest.boot()?;
    guest.wait_for_guest()?;
    thread::sleep(IDLE_TIME);
    guest.pause()?;
    guest.snapshot(&guest.prepare_snapshot(snapshot, None)?)
}
