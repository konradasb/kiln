//! The KVM device that knows the host devices of a VM (`KVM_DEV_TYPE_VFIO`).

use std::os::fd::{AsRawFd, BorrowedFd};
use std::ptr;
use std::sync::OnceLock;

use kvm_bindings::{
    KVM_DEV_VFIO_GROUP, KVM_DEV_VFIO_GROUP_ADD, KVM_DEV_VFIO_GROUP_DEL, kvm_create_device,
    kvm_device_attr, kvm_device_type_KVM_DEV_TYPE_VFIO,
};
use kvm_ioctls::{DeviceFd, VmFd};

use super::refused;
use kiln_hypervisor::HypervisorError;

/// Adds the VFIO file of a group or of a device. The first call creates the KVM device.
///
/// Since Linux 6.6, the attribute is `KVM_DEV_VFIO_FILE_ADD` and also accepts the file of a device.
/// It has the same number as the older attribute, which accepts only groups.
pub(super) fn register(
    vm: &VmFd,
    device: &OnceLock<DeviceFd>,
    file: BorrowedFd<'_>,
) -> Result<(), HypervisorError> {
    if device.get().is_none() {
        let mut request = kvm_create_device {
            type_: kvm_device_type_KVM_DEV_TYPE_VFIO,
            ..kvm_create_device::default()
        };
        let created = vm.create_device(&mut request);
        // Only one thread adds devices to a VM. If there were two, the second KVM device would be
        // refused.
        let _ = device.set(created.map_err(refused("create a VFIO device"))?);
    }
    let action = "use a VFIO file";
    device.get().map_or(Ok(()), |device| {
        change(device, KVM_DEV_VFIO_GROUP_ADD, file).map_err(refused(action))
    })
}

/// Removes a VFIO file. KVM otherwise keeps it open, and nobody else can use the device.
pub(super) fn forget(
    device: &OnceLock<DeviceFd>,
    file: BorrowedFd<'_>,
) -> Result<(), HypervisorError> {
    let action = "release a VFIO file";
    device.get().map_or(Ok(()), |device| {
        change(device, KVM_DEV_VFIO_GROUP_DEL, file).map_err(refused(action))
    })
}

/// Changes the list of files.
fn change(
    device: &DeviceFd,
    attribute: u32,
    file: BorrowedFd<'_>,
) -> Result<(), kvm_ioctls::Error> {
    let descriptor = file.as_raw_fd();
    let attribute = kvm_device_attr {
        group: KVM_DEV_VFIO_GROUP,
        attr: attribute.into(),
        // The conversion cannot fail, because an address has at most 64 bits.
        addr: u64::try_from(ptr::from_ref(&descriptor).expose_provenance()).unwrap_or(0),
        flags: 0,
    };
    // KVM reads a 32-bit integer at the address, which exists until the call returns.
    device.set_device_attr(&attribute)
}
