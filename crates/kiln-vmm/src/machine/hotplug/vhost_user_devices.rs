//! vhost-user devices that are added to a machine or removed from it.
//!
//! The confined process cannot connect to a back end. A client passes the first connection, and the
//! [ring server](kiln_block::RingSupply) establishes the later ones.

use std::os::fd::OwnedFd;

use kiln_spec::{VhostUserSpec, VmSpec};

use crate::machine::board::SlotDevice;
use crate::machine::hotplug::UnpluggedDevice;
use crate::machine::{MachineError, Parts};

/// The open files of a vhost-user device that is added to a running VM.
#[derive(Debug)]
pub struct BackEndFiles {
    /// A non-blocking connection to the back end, over which nothing was sent.
    pub connection: OwnedFd,
    /// The directory of the socket. Kiln uses it to connect again after a restart of the back end.
    pub directory: OwnedFd,
}

impl Parts {
    /// Performs the handshake with a back end, and creates its device. `spec` is the spec of the
    /// machine without the device. This method waits for the back end up to 5 s.
    ///
    /// # Errors
    ///
    /// Fails if the guest memory cannot be shared, if the back end cannot serve the device, or if
    /// the host cannot provide the resources of the device.
    pub(crate) fn create_vhost_user(
        &mut self,
        mut spec: VmSpec,
        mut device: VhostUserSpec,
        back_end: BackEndFiles,
    ) -> Result<UnpluggedDevice, MachineError> {
        if self.board.memory().file().is_none() {
            return Err(MachineError::PrivateMemory);
        }
        let devices =
            self.create(|assembly| assembly.add_passed_vhost_user(&mut device, back_end))?;
        // Only the pmem devices follow in the order of the spec.
        let position = self.first_pmem();
        spec.vhost_user.push(device);
        Ok(UnpluggedDevice {
            devices,
            spec,
            position,
            image: None,
        })
    }

    /// Requests the guest to release a vhost-user device.
    pub(crate) fn request_vhost_user_removal(&self, index: usize) -> Result<(), MachineError> {
        let position = self.first_vhost_user().saturating_add(index);
        self.board.request_removal(SlotDevice::Virtio(position))
    }

    /// Returns the position of the first vhost-user device in the order of the spec, or that of a
    /// new one if there is none.
    pub(super) fn first_vhost_user(&self) -> usize {
        self.first_pmem().saturating_sub(self.spec.vhost_user.len())
    }
}
