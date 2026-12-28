//! The devices that other processes implement (vhost-user).

use std::ffi::OsStr;
use std::os::fd::BorrowedFd;
use std::sync::Arc;

use kiln_spec::{VhostUserSpec, VhostUserType};
use kiln_units::MacAddress;
use kiln_vhost_user::{BackEndError, PassedBackEnd, VhostUser, VhostUserSettings};
use kiln_virtio::DeviceKind;

use super::networks::random_address;
use super::{DeviceAssembly, DeviceSubject};
use crate::machine::{BackEndFiles, MachineError};

impl DeviceAssembly<'_> {
    /// Connects to the back end of a device, and adds the device. A missing MAC address is
    /// generated and added to the spec.
    pub(super) fn add_vhost_user(&mut self, spec: &mut VhostUserSpec) -> Result<(), MachineError> {
        self.add_connected_vhost_user(spec, VhostUser::connect)
    }

    /// Adds a device like [`Self::add_vhost_user`], for a back end to which a client has connected.
    pub(in crate::machine) fn add_passed_vhost_user(
        &mut self,
        spec: &mut VhostUserSpec,
        back_end: BackEndFiles,
    ) -> Result<(), MachineError> {
        let rings = Arc::clone(&self.done.io_devices.rings);
        let connector =
            move |directory: BorrowedFd<'_>, name: &OsStr| rings.connect_to_stream(directory, name);
        let back_end = PassedBackEnd {
            connection: back_end.connection,
            directory: back_end.directory,
            connector: Box::new(connector),
        };
        self.add_connected_vhost_user(spec, |settings| {
            VhostUser::with_passed_back_end(settings, back_end)
        })
    }

    /// Adds the device that `connect` returns for the settings in the spec.
    fn add_connected_vhost_user(
        &mut self,
        spec: &mut VhostUserSpec,
        connect: impl FnOnce(VhostUserSettings) -> Result<VhostUser, BackEndError>,
    ) -> Result<(), MachineError> {
        let id = spec.id.clone().unwrap_or_default();
        if spec.kind == VhostUserType::Network && spec.mac.is_none() {
            spec.mac = Some(random_address()?);
        }
        let settings = settings_of(spec)?;
        let device = connect(settings).and_then(|device| {
            if self.tracks_changes {
                device.check_write_log()?;
            }
            if self.saves_at_panic && !spec.kind.is_stateless() {
                // Otherwise the first panic would show the problem.
                device.check_state_transfer()?;
            }
            Ok(device)
        });
        let device = device.map_err(|source| match source {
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
