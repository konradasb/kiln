//! The reasons why a device of the host cannot be passed through.

use std::io;

use kiln_error_codes::ErrorCode;
use kiln_hypervisor::HypervisorError;
use kiln_interrupts::InterruptError;
use kiln_units::{ByteSize, PciAddress};
use kiln_vfio_files::VfioFilesError;
use thiserror::Error;

/// The reason why a device of the host cannot be passed through.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PassthroughError {
    /// The files of the device cannot be opened.
    #[error(transparent)]
    Files(#[from] VfioFilesError),
    /// Another device in the IOMMU group has a driver of the host.
    #[error(
        "the PCI device {address} is in IOMMU group {group} with a device that the host still uses"
    )]
    GroupInUse {
        /// The address.
        address: PciAddress,
        /// The number of the group.
        group: u32,
    },
    /// The kernel refused a request.
    #[error("cannot {action} of the PCI device {address}: {source}")]
    Refused {
        /// The address.
        address: PciAddress,
        /// The operation and its object.
        action: &'static str,
        /// The cause.
        source: io::Error,
    },
    /// Another process has the device or its IOMMU group.
    #[error(
        "cannot take control of the PCI device {address}: another process uses the device, or \
             another device of its IOMMU group"
    )]
    InUse {
        /// The address.
        address: PciAddress,
    },
    /// The devices of one VM have different interfaces.
    #[error(
        "the PCI device {address} is available only through another interface of VFIO than \
             the other devices of the VM"
    )]
    OtherInterface {
        /// The address.
        address: PciAddress,
    },
    /// Kiln cannot pass through a device of this kind.
    #[error("the PCI device {address} cannot be passed through: {reason}")]
    Unsupported {
        /// The address.
        address: PciAddress,
        /// The missing property.
        reason: &'static str,
    },
    /// The registers of the device do not fit into the address space of the guest.
    #[error(
        "the guest has no free address range of {size} for the registers of the PCI device {address}"
    )]
    NoAddresses {
        /// The address.
        address: PciAddress,
        /// The size of the registers.
        size: ByteSize,
    },
    /// The process may not lock the memory of the guest.
    #[error("this process may not lock {size} of guest memory for PCI devices")]
    LockLimit {
        /// The size of the memory.
        size: ByteSize,
    },
    /// The memory of the guest cannot be made accessible to the devices.
    #[error("cannot make the guest memory accessible to PCI devices: {source}")]
    Memory {
        /// The cause.
        source: io::Error,
    },
    /// The interrupts of the device cannot be connected to the guest.
    #[error(transparent)]
    Interrupt(#[from] InterruptError),
    /// KVM refused the device.
    #[error(transparent)]
    Hypervisor(#[from] HypervisorError),
}

impl PassthroughError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Files(error) => error.code(),
            Self::GroupInUse { .. } => ErrorCode::HostDeviceNotReady,
            Self::Refused { .. }
            | Self::InUse { .. }
            | Self::OtherInterface { .. }
            | Self::Unsupported { .. }
            | Self::NoAddresses { .. }
            | Self::Memory { .. }
            | Self::Hypervisor(_)
            | Self::Interrupt(_) => ErrorCode::HostDeviceNotUsable,
            Self::LockLimit { .. } => ErrorCode::LockedMemoryLimit,
        }
    }

    /// Returns the fix, if the host can be changed so that the operation succeeds.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::Files(error) => error.fix(),
            Self::GroupInUse { group, .. } => Some(format!(
                "bind all devices in /sys/kernel/iommu_groups/{group}/devices to `vfio-pci`"
            )),
            Self::LockLimit { .. } => Some(
                "raise the limit to more than the memory size of the VM: `ulimit -l unlimited`, or \
                 `LimitMEMLOCK=infinity` in a systemd unit"
                    .to_owned(),
            ),
            _ => None,
        }
    }
}
