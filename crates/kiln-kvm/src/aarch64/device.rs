//! Requests to a device that KVM emulates.
//!
//! The registers and the operations of a device are attributes. An attribute has a group, and a
//! number in this group. KVM accesses 4 or 8 bytes for a value, depending on the group. Kiln always
//! passes the address of 8 bytes. An aarch64 host is little-endian, so the lower half of a value
//! has the same address as the value.
#![expect(
    unsafe_code,
    reason = "KVM writes the value of an attribute to an address"
)]

use std::ptr;

use kiln_hypervisor::HypervisorError;
use kvm_bindings::{kvm_create_device, kvm_device_attr, kvm_device_type};
use kvm_ioctls::{DeviceFd, VmFd};

use super::super::refused;

/// The group of an attribute, and its number in the group.
#[derive(Clone, Copy, Debug)]
pub(super) struct Attribute(pub(super) u32, pub(super) u64);

/// A device in KVM.
#[derive(Debug)]
pub(super) struct Device(DeviceFd);

impl Device {
    /// Creates a device of a VM. `name` is its name for the error message.
    pub(super) fn new(
        vm: &VmFd,
        kind: kvm_device_type,
        name: &'static str,
    ) -> Result<Self, HypervisorError> {
        let mut device = kvm_create_device {
            type_: kind,
            ..Default::default()
        };
        vm.create_device(&mut device)
            .map(Self)
            .map_err(|error| match error.errno() {
                // The host has another interrupt controller, such as a `GICv2`.
                libc::ENODEV => HypervisorError::MissingCapability { capability: name },
                _ => refused("create the interrupt controller")(error),
            })
    }

    /// Performs the operation of an attribute without a value.
    pub(super) fn perform(&self, operation: Attribute) -> Result<(), kvm_ioctls::Error> {
        self.0.set_device_attr(&request(operation, 0))
    }

    /// Sets the value of an attribute.
    pub(super) fn set(&self, attribute: Attribute, value: u64) -> Result<(), kvm_ioctls::Error> {
        let address = address(ptr::from_ref(&value))?;
        self.0.set_device_attr(&request(attribute, address))
    }

    /// Returns the value of an attribute.
    pub(super) fn get(&self, attribute: Attribute) -> Result<u64, kvm_ioctls::Error> {
        let mut value = 0_u64;
        let mut request = request(attribute, address(ptr::from_mut(&mut value).cast_const())?);
        // SAFETY: KVM writes at most 8 bytes to this address, because no attribute of the interrupt
        // controllers is larger. The address is that of `value`, which has 8 bytes and is not
        // accessed during the call.
        unsafe { self.0.get_device_attr(&mut request) }?;
        Ok(value)
    }
}

/// Returns a request for an attribute, with the address of its value.
fn request(Attribute(group, number): Attribute, address: u64) -> kvm_device_attr {
    kvm_device_attr {
        flags: 0,
        group,
        attr: number,
        addr: address,
    }
}

/// Returns the address of a value for KVM.
fn address(value: *const u64) -> Result<u64, kvm_ioctls::Error> {
    u64::try_from(value.expose_provenance()).map_err(|_| kvm_ioctls::Error::new(libc::EFAULT))
}
