//! Addition and removal of the simulated devices, which exist only in the spec of the VM.

use kiln_error_codes::ErrorCode;
use kiln_spec::{
    DiskSpec, HostDeviceSpec, NetworkSpec, PmemSpec, ShareSpec, VhostUserSpec, VmSpec,
};

use super::{SimulatedService, no_device};
use crate::{Change, Creation, Problem, Vm};

/// A device in the spec of a VM.
pub(super) trait DeviceSpec: PartialEq + Sized {
    /// Returns the ID.
    fn id(&self) -> Option<&str>;

    /// Returns the devices of this kind.
    fn all(spec: &mut VmSpec) -> &mut Vec<Self>;
}

/// Implements [`DeviceSpec`] for the elements of a list in the spec.
macro_rules! device_specs {
    ($($device:ty: $id:ident in $list:ident,)*) => {
        $(impl DeviceSpec for $device {
            fn id(&self) -> Option<&str> {
                self.$id.as_deref()
            }

            fn all(spec: &mut VmSpec) -> &mut Vec<Self> {
                &mut spec.$list
            }
        })*
    };
}

device_specs! {
    DiskSpec: id in disks,
    NetworkSpec: id in networks,
    ShareSpec: tag in shares,
    VhostUserSpec: id in vhost_user,
    PmemSpec: id in pmem,
    HostDeviceSpec: id in host_devices,
}

impl SimulatedService {
    /// Adds a device to the spec, and records the event `added` if the device is new.
    pub(super) fn add<D: DeviceSpec>(
        &mut self,
        name: &str,
        device: D,
        added: Change,
    ) -> Result<Creation, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let devices = D::all(&mut vm.spec);
        if devices.contains(&device) {
            return Ok(Creation::Existing(vm.clone()));
        }
        if devices.iter().any(|other| other.id() == device.id()) {
            let detail = "the VM has another device with this ID";
            return Err(Box::new(Problem::new(ErrorCode::DeviceExists, detail)));
        }
        devices.push(device);
        self.events.record(added);
        Ok(Creation::New(vm.clone()))
    }

    /// Removes a device from the spec at once, records the event `removed`, and returns the VM with
    /// the device, as a guest that has not released it yet.
    pub(super) fn remove<D: DeviceSpec>(
        &mut self,
        name: &str,
        id: &str,
        removed: Change,
    ) -> Result<Vm, Box<Problem>> {
        let vm = self.vm.as_mut().filter(|vm| vm.name == name);
        let vm = vm.ok_or_else(|| Problem::no_vm(name))?;
        let before = vm.clone();
        let devices = D::all(&mut vm.spec);
        let position = devices.iter().position(|device| device.id() == Some(id));
        devices.remove(position.ok_or_else(no_device)?);
        self.events.record(removed);
        Ok(before)
    }
}
