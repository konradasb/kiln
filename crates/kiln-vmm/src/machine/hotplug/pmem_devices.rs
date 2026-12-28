//! Pmem devices that are added to a machine or removed from it.
//!
//! The image of a pmem device is guest memory, so the vCPUs, the devices of Kiln, vhost-net and the
//! back ends of vhost-user devices can all access it. A new image is mapped for all of them before
//! the guest detects the device. After a removal, each of them releases the image at its own time,
//! and the last one in the VM process unmaps it ([`AttachedFile`]).

use std::os::fd::OwnedFd;
use std::slice;

use kiln_image::Image;
use kiln_memory::AttachedFile;
use kiln_spec::{PmemSpec, VmSpec};

use crate::machine::board::SlotDevice;
use crate::machine::hotplug::UnpluggedDevice;
use crate::machine::pmem_files::{attach_image, image_in_file};
use crate::machine::{MachineError, Parts};

impl Parts {
    /// Creates a pmem device for an open image. `spec` is the spec of the machine without the
    /// device.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the image is in use or unsuitable, if the guest cannot address
    /// it, or if the host cannot provide the resources of the device.
    pub(crate) fn create_pmem(
        &mut self,
        mut spec: VmSpec,
        device: PmemSpec,
        file: OwnedFd,
    ) -> Result<UnpluggedDevice, MachineError> {
        let image = image_in_file(&device, file)?;
        let attached = self.map_image(&device, &image)?;
        let updated = self.io_devices.update_vhost_memory();
        let range = attached.range();
        let created =
            updated.and_then(|()| self.create(|assembly| assembly.add_pmem(&device, image, range)));
        let devices = created.inspect_err(|_| self.release_image(&attached))?;
        // No device follows the pmem devices in the order of the spec.
        let position = self.board.virtio_count();
        spec.pmem.push(device);
        Ok(UnpluggedDevice {
            devices,
            spec,
            position,
            image: Some(attached),
        })
    }

    /// Requests the guest to release a pmem device.
    pub(crate) fn request_pmem_removal(&self, index: usize) -> Result<(), MachineError> {
        let position = self.first_pmem().saturating_add(index);
        self.board.request_removal(SlotDevice::Virtio(position))
    }

    /// Returns the position of the first pmem device in the order of the spec.
    pub(super) fn first_pmem(&self) -> usize {
        let count = self.board.virtio_count();
        count.saturating_sub(self.spec.pmem.len())
    }

    /// Removes an image from the guest memory. The vCPUs, vhost-net and the back ends of vhost-user
    /// devices can access it until [`Self::release_image`].
    pub(super) fn detach_image(&self, index: usize) -> Option<AttachedFile> {
        let memory = self.board.memory();
        let image = memory.attached_files().into_iter().nth(index)?;
        memory.detach_file(&image);
        Some(image)
    }

    /// Ends all accesses to an image that is not a part of the guest memory any more, or that no
    /// device uses. If the host refuses, the image stays mapped, so that no access can reach other
    /// memory of this process.
    pub(super) fn release_image(&self, image: &AttachedFile) {
        self.board.memory().detach_file(image);
        if let Err(error) = self.io_devices.update_vhost_memory() {
            log::error!("the image of a removed pmem device stays in use: {error}");
        }
        if let Err(error) = self.board.vm.remove_attached_file(image) {
            log::error!("the guest keeps the image of a removed pmem device: {error}");
        }
    }

    /// Maps a new image into the guest memory, where the devices of Kiln and the vCPUs can access
    /// it.
    fn map_image(&self, device: &PmemSpec, image: &Image) -> Result<AttachedFile, MachineError> {
        let memory = self.board.memory();
        let attached = attach_image(device, image, memory)?;
        let mapped = self.check_addresses().and_then(|()| {
            let added = self.board.vm.add_attached_files(slice::from_ref(&attached));
            Ok(added?)
        });
        mapped.inspect_err(|_| memory.detach_file(&attached))?;
        Ok(attached)
    }

    /// Checks that the guest can address all images.
    fn check_addresses(&self) -> Result<(), MachineError> {
        let memory = self.board.memory();
        self.address_limit.check(memory)?;
        let window = self.board.large_bar_window();
        window.map_or(Ok(()), |window| window.check_attached_files(memory))
    }
}
