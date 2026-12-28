//! The devices that other processes implement (vhost-user).

use kiln_spec::{VhostUserSpec, VhostUserType};
use kiln_units::MacAddress;
use kiln_vhost_user::{BackEndError, VhostUser, VhostUserSettings};
use kiln_virtio::DeviceKind;

use super::networks::random_address;
use super::{DeviceAssembly, DeviceSubject};
use crate::machine::MachineError;

impl DeviceAssembly<'_> {
    /// Connects to the back end of a device, and adds the device. A missing MAC address is
    /// generated and added to the spec.
    pub(super) fn add_vhost_user(&mut self, spec: &mut VhostUserSpec) -> Result<(), MachineError> {
        let id = spec.id.clone().unwrap_or_default();
        if spec.kind == VhostUserType::Network && spec.mac.is_none() {
            spec.mac = Some(random_address()?);
        }
        let settings = settings_of(spec)?;
        let device = VhostUser::connect(settings).map_err(|source| match source {
            BackEndError::Host(source) => MachineError::exhausted("a vhost-user device")(source),
            source => MachineError::BackEnd {
                id: id.clone(),
                socket: spec.socket.clone(),
                source,
            },
        })?;
        let device = self.add(device, DeviceSubject::VhostUser { id });
        self.done.io_devices.back_ends.push(device);
        Ok(())
    }
}

/// Returns the settings for a device.
fn settings_of(spec: &VhostUserSpec) -> Result<VhostUserSettings, MachineError> {
    let number = |number: u32| {
        // A valid spec has small numbers.
        u16::try_from(number).map_err(|_| MachineError::WrongState {
            problem: "a vhost-user device has too many or too large queues",
        })
    };
    Ok(VhostUserSettings {
        name: spec.id.clone().unwrap_or_default(),
        socket: spec.socket.clone(),
        kind: device_kind(spec.kind),
        queue_count: number(spec.queue_count())?,
        queue_size: number(spec.queue_size)?,
        mac_address: spec.mac.map_or_default(MacAddress::octets),
    })
}

/// Returns the virtio device type.
fn device_kind(kind: VhostUserType) -> DeviceKind {
    match kind {
        VhostUserType::Block => DeviceKind::Block,
        VhostUserType::Network => DeviceKind::Network,
        VhostUserType::FileSystem => DeviceKind::FileSystem,
        VhostUserType::Scsi => DeviceKind::Scsi,
        VhostUserType::Entropy => DeviceKind::Entropy,
        VhostUserType::Console => DeviceKind::Console,
        VhostUserType::Sound => DeviceKind::Sound,
        VhostUserType::I2c => DeviceKind::I2c,
        VhostUserType::Gpio => DeviceKind::Gpio,
    }
}
