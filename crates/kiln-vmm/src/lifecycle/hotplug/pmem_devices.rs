//! Hotplug of pmem devices.

use std::os::fd::OwnedFd;

use kiln_spec::PmemSpec;

use super::{HotplugError, check_id, check_new, create, find, request_removal};
use crate::Vm;

impl Vm {
    /// Adds a pmem device to the running guest, which detects it without a rescan. The spec of the
    /// VM contains the device from then on.
    ///
    /// `image` must be open with the access that the spec requests. The guest runs while the image
    /// is mapped, and is paused while the device is connected.
    ///
    /// # Errors
    ///
    /// Fails without any change if the VM does not support hotplug, is neither running nor paused,
    /// or has no free PCI slot, if the spec of the device is invalid, if another VM uses the image,
    /// and if the guest cannot address the image.
    pub fn add_pmem(&mut self, device: PmemSpec, image: OwnedFd) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let mut spec = self.spec.clone();
        check_id(&spec, device.id.as_deref())?;
        spec.pmem.push(device);
        spec.name_devices();
        check_new(&spec)?;
        let device = spec.pmem.pop().ok_or(HotplugError::Ended)?;
        let parts = self.parts_mut().ok_or(HotplugError::Ended)?;
        let device = create(|| parts.create_pmem(spec, device, image))?;
        self.plug(device)
    }

    /// Requests the guest to release a pmem device, like [`Self::request_disk_removal`]. The image
    /// is unlocked after the guest has released the device, and after other devices have used all
    /// their buffers in the image. A forked child keeps an inherited image locked until its end.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not support hotplug, is neither running nor paused, or has no such
    /// device.
    pub fn request_pmem_removal(&mut self, id: &str) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let devices = self.spec.pmem.iter();
        let ids = devices.map(|device| device.id.as_deref().unwrap_or_default());
        let index = find("pmem device", id, ids)?;
        let parts = self.parts().ok_or(HotplugError::Ended)?;
        request_removal(|| parts.request_pmem_removal(index))
    }
}
