//! The KVM backend.
//!
//! The crate `kvm-ioctls` performs the system calls. The `unsafe` code here covers the obligations
//! of its callers: memory that is registered with KVM must remain mapped, and only the valid field
//! of a union may be read.

#[cfg(target_arch = "aarch64")]
mod aarch64;
mod host_devices;
mod interruption;
mod memory_slots;
mod statistics;
mod vcpu;
mod vm;
#[cfg(target_arch = "x86_64")]
mod x86_64;

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};

use kiln_units::ByteSize;
use kvm_ioctls::{Cap, VmFd};

#[cfg(target_arch = "aarch64")]
use self::aarch64 as architecture;
pub use self::architecture::VcpuState;
#[cfg(target_arch = "aarch64")]
pub use self::architecture::{InterruptControllerState, WritableFeatures};
pub use self::interruption::VcpuInterrupter;
use self::vm::KvmVm;
#[cfg(target_arch = "x86_64")]
use self::x86_64 as architecture;
use crate::{Hypervisor, HypervisorError, Vm};

/// The KVM capabilities that all architectures require, with their names for error messages.
const REQUIRED_CAPABILITIES: &[(Cap, &str)] = &[
    (Cap::UserMemory, "KVM_CAP_USER_MEMORY"),
    (Cap::ImmediateExit, "KVM_CAP_IMMEDIATE_EXIT"),
    (Cap::Ioeventfd, "KVM_CAP_IOEVENTFD"),
    (Cap::Irqfd, "KVM_CAP_IRQFD"),
    (Cap::IrqRouting, "KVM_CAP_IRQ_ROUTING"),
];

/// The KVM hypervisor of Linux.
#[derive(Debug)]
pub struct Kvm {
    /// `/dev/kvm`.
    device: kvm_ioctls::Kvm,
}

impl Kvm {
    /// Opens `/dev/kvm`, and checks for all required capabilities.
    ///
    /// # Errors
    ///
    /// Fails if KVM is not available, if this process has no permission, if a capability is
    /// missing, or if the pages of the host do not have 4 KiB.
    pub fn open() -> Result<Self, HypervisorError> {
        check_page_size(ByteSize::from_usize(rustix::param::page_size()))?;
        let device = kvm_ioctls::Kvm::new().map_err(|error| HypervisorError::Open {
            source: error.into(),
        })?;
        let required = REQUIRED_CAPABILITIES
            .iter()
            .chain(architecture::REQUIRED_CAPABILITIES);
        for (capability, name) in required {
            if !device.check_extension(*capability) {
                return Err(HypervisorError::MissingCapability { capability: name });
            }
        }
        Ok(Self { device })
    }

    /// Creates an empty VM.
    ///
    /// KVM returns `EINTR` if a signal is pending for this thread. The kernel uses the same
    /// mechanism for internal work, for example for the cleanup of an `io_uring`. The kernel
    /// handles both before the next attempt, so the loop terminates.
    fn create_machine(&self) -> Result<VmFd, HypervisorError> {
        loop {
            match architecture::create_vm(&self.device) {
                Err(error) if error.errno() == libc::EINTR => {}
                result => return result.map_err(refused("create a VM")),
            }
        }
    }
}

impl AsFd for Kvm {
    #[expect(
        unsafe_code,
        reason = "`kvm-ioctls` provides only the raw file descriptor"
    )]
    fn as_fd(&self) -> BorrowedFd<'_> {
        // SAFETY: the file descriptor remains open while `self.device` is borrowed.
        unsafe { BorrowedFd::borrow_raw(self.device.as_raw_fd()) }
    }
}

impl Hypervisor for Kvm {
    fn create_vm(&self) -> Result<Box<dyn Vm>, HypervisorError> {
        let machine = self.create_machine()?;
        let details = architecture::VmDetails::prepare(&self.device, &machine)?;
        Ok(Box::new(KvmVm::new(machine, details)))
    }

    fn max_vcpus(&self) -> usize {
        self.device.get_max_vcpus()
    }
}

/// Returns a function that converts the error of a system call, and adds the requested action.
fn refused(action: &'static str) -> impl FnOnce(kvm_ioctls::Error) -> HypervisorError {
    move |error| HypervisorError::Refused {
        action,
        source: io::Error::from(error),
    }
}

/// Checks the page size of the host. See decision 0154.
fn check_page_size(size: ByteSize) -> Result<(), HypervisorError> {
    if size == ByteSize::from_kib(4) {
        Ok(())
    } else {
        Err(HypervisorError::PageSize { size })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pages_of_4_kib_are_supported() {
        assert!(check_page_size(ByteSize::from_kib(4)).is_ok());
        for size in [16, 64].map(ByteSize::from_kib) {
            let error = check_page_size(size).unwrap_err();
            assert!(error.to_string().contains(&size.to_string()), "{error}");
        }
    }
}
