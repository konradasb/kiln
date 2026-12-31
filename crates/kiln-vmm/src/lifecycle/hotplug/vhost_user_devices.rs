//! Hotplug of vhost-user devices.

use kiln_spec::VhostUserSpec;

use super::{HotplugError, check_id, check_new, create, find, request_removal};
use crate::{BackEndFiles, Vm};

impl Vm {
    /// Adds a vhost-user device to the running guest, which detects it without a rescan. The spec
    /// of the VM contains the device from then on.
    ///
    /// This method waits up to 5 s for the replies of the back end. The guest runs in the meantime,
    /// and is paused while the device is connected.
    ///
    /// # Errors
    ///
    /// Fails without any change if the VM does not support hotplug, is neither running nor paused,
    /// has no free PCI slot, or has memory that cannot be [shared](kiln_spec::MemorySpec::shared),
    /// if the spec of the device is invalid, and if the back end cannot serve the device.
    pub fn add_vhost_user(
        &mut self,
        device: VhostUserSpec,
        back_end: BackEndFiles,
    ) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let mut spec = self.spec.clone();
        check_id(&spec, device.id.as_deref())?;
        spec.vhost_user.push(device);
        spec.name_devices();
        check_new(&spec)?;
        let device = spec.vhost_user.pop().ok_or(HotplugError::Ended)?;
        let parts = self.parts_mut().ok_or(HotplugError::Ended)?;
        let device = create(|| parts.create_vhost_user(spec, device, back_end))?;
        self.plug(device)
    }

    /// Requests the guest to release a vhost-user device, like [`Self::request_disk_removal`]. The
    /// connection to the back end is closed after the guest has released the device.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not support hotplug, is neither running nor paused, or has no such
    /// device.
    pub fn request_vhost_user_removal(&mut self, id: &str) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let devices = self.spec.vhost_user.iter();
        let ids = devices.map(|device| device.id.as_deref().unwrap_or_default());
        let index = find("vhost-user device", id, ids)?;
        let parts = self.parts().ok_or(HotplugError::Ended)?;
        request_removal(|| parts.request_vhost_user_removal(index))
    }
}
