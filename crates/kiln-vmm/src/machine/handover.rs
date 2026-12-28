//! The part of the machine in the handover of a VM to the destination of its migration.

use kiln_image::Image;
use kiln_migration::GuestState;

use super::memory_layout::GrownMemory;
use super::pmem_files::error_of_pmem;
use super::virtio_devices::error_of_disk;
use super::{MachineError, Parts};
use crate::migration::{Outline, UnreleasedVm};
use crate::{MigrationTarget, SnapshotError};

impl Parts {
    /// Describes the VM for the destination of a migration.
    ///
    /// # Errors
    ///
    /// Fails if a device cannot be migrated.
    pub(crate) fn describe_for(&self, target: &MigrationTarget) -> Result<(), SnapshotError> {
        if !self.spec.host_devices.is_empty() {
            return Err(SnapshotError::NotMigratable {
                problem: "a PCI device of the host cannot move to another host",
            });
        }
        if !self.io_devices.back_ends_can_log() {
            return Err(SnapshotError::NotMigratable {
                problem: "the back end of a vhost-user device cannot log its memory writes",
            });
        }
        let memory = GrownMemory::of(self.board.memory());
        let processor = self.processors.description();
        let outline = Outline::of(&self.spec, processor, memory);
        target.describe(&outline, self.processors.counter_hz())
    }

    /// Unlocks the images of all disks and pmem devices. The devices must be at rest, and must not
    /// resume before [`Self::lock_disks_again`] has succeeded.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the operation. Some images may be unlocked then.
    pub(crate) fn unlock_disks(&self) -> Result<(), MachineError> {
        let mut disks = self.io_devices.disks.iter();
        let unlocked = disks.try_for_each(|disk| disk.unlock_files());
        let mut images = self.io_devices.pmem.iter().map(|device| device.image());
        let unlocked = unlocked.and_then(|()| images.try_for_each(Image::unlock));
        unlocked.map_err(MachineError::exhausted("to unlock a disk image"))
    }

    /// Locks the images again.
    ///
    /// # Errors
    ///
    /// Fails if another VM uses an image.
    pub(crate) fn lock_disks_again(&self) -> Result<(), MachineError> {
        for (disk, spec) in self.io_devices.disks.iter().zip(&self.spec.disks) {
            let locked = disk.lock_files_again();
            locked.map_err(|source| error_of_disk(spec, source))?;
        }
        for (device, spec) in self.io_devices.pmem.iter().zip(&self.spec.pmem) {
            let locked = device.image().lock_again();
            locked.map_err(|source| error_of_pmem(spec, source.into()))?;
        }
        Ok(())
    }

    /// Releases the VM to the destination. An event reports the result.
    pub(crate) fn hand_over(&self, vm: UnreleasedVm, guest: GuestState) {
        self.loader.hand_over(vm, guest);
    }
}
