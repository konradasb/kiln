//! The vsock device.

use kiln_spec::VsockSpec;
use kiln_vsock::{GuestCid, Vsock, VsockSettings, VsockSocket};

use super::{DeviceAssembly, DeviceSubject};
use crate::machine::MachineError;

impl DeviceAssembly<'_> {
    /// Adds the vsock device with its Unix socket.
    pub(super) fn add_vsock(
        &mut self,
        spec: &VsockSpec,
        socket: VsockSocket,
    ) -> Result<(), MachineError> {
        let settings = VsockSettings {
            guest_cid: GuestCid::new(spec.cid)?,
            host_ports: spec.host_ports.clone(),
        };
        let worker = self.done.workers.of_vsock(!spec.host_ports.is_empty())?;
        let vsock = Vsock::new(worker, socket, settings);
        let vsock = vsock.map_err(MachineError::exhausted("to create a file descriptor"))?;
        self.done.io_devices.vsock = Some(self.add(vsock, DeviceSubject::Other));
        Ok(())
    }
}
