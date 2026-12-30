//! The part of the machine in the handover of a VM to the destination of its migration.

use kiln_image::Image;
use kiln_memory_hotplug::HeldBlocks;
use kiln_migration::GuestState;

use super::memory_layout::GrownMemory;
use super::pmem_files::error_of_pmem;
use super::virtio_devices::{error_of_disk, error_of_overlay};
use super::{MachineError, Parts};
use crate::migration::{CopiedOverlay, Outline, UnreleasedVm};
use crate::{MigrationTarget, SnapshotError};

impl Parts {
    /// Describes the VM for the destination of a migration. The description contains the plugged
    /// memory, so the caller must hold it until the end of the migration.
    ///
    /// # Errors
    ///
    /// Fails if a device cannot be migrated.
    pub(crate) fn describe_for(
        &self,
        target: &MigrationTarget,
    ) -> Result<Option<HeldBlocks>, SnapshotError> {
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
        let held = self.memory_devices.hold();
        let memory = GrownMemory::of(self.board.memory());
        let processor = self.processors.description();
        let overlays = self.describe_overlays(target)?;
        let outline = Outline::of(&self.spec, processor, memory, overlays);
        target.describe(&outline, self.processors.counter_hz())?;
        Ok(held)
    }

    /// Describes the overlays that are copied, in the order of the spec.
    fn describe_overlays(
        &self,
        target: &MigrationTarget,
    ) -> Result<Vec<CopiedOverlay>, MachineError> {
        let disks = self.io_devices.disks.iter().zip(&self.spec.disks);
        let copied = disks.filter(|(_, spec)| target.copies_overlay_of(spec));
        let overlays = copied.map(|(disk, spec)| {
            let contents = disk.overlay_outline();
            let contents = contents.map_err(|source| error_of_overlay(spec, source))?;
            Ok(CopiedOverlay::of(
                spec.id.clone().unwrap_or_default(),
                &contents,
            ))
        });
        overlays.collect()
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
        let unlocked = unlocked.and_then(|()| images.try_for_each(Image::unlock_for_successor));
        unlocked.map_err(MachineError::exhausted("to unlock a disk image"))
    }

    /// Locks the images again.
    ///
    /// # Errors
    ///
    /// Fails if another VM uses an image. All images are unlocked then, because the guest may still
    /// run on the destination, or start there again.
    pub(crate) fn lock_disks_again(&self) -> Result<(), MachineError> {
        self.lock_each_disk().inspect_err(|_| {
            if let Err(error) = self.unlock_disks() {
                log::warn!("{error}");
            }
        })
    }

    /// Locks the images in order, and stops at the first error.
    fn lock_each_disk(&self) -> Result<(), MachineError> {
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
