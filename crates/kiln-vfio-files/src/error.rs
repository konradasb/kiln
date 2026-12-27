//! The reasons why the files of a device cannot be opened.

use std::io;

use kiln_error_codes::ErrorCode;
use kiln_units::PciAddress;
use thiserror::Error;

/// The reason why the files of a device cannot be opened.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum VfioFilesError {
    /// The host has no device at this address.
    #[error("the host has no PCI device {address}")]
    NotFound {
        /// The address.
        address: PciAddress,
    },
    /// The device has no driver, or one that is not a driver of VFIO.
    #[error("the PCI device {address} is not bound to `vfio-pci`, but {}", described(driver.as_deref()))]
    NotBound {
        /// The address.
        address: PciAddress,
        /// The driver of the device.
        driver: Option<String>,
    },
    /// The host has no active IOMMU.
    #[error("the PCI device {address} has no IOMMU group, because the host has no active IOMMU")]
    NoIommu {
        /// The address.
        address: PciAddress,
    },
    /// The file of the device or of its group cannot be opened.
    #[error("cannot open {path} for the PCI device {address}: {source}")]
    Open {
        /// The address.
        address: PciAddress,
        /// The path.
        path: String,
        /// The cause.
        source: io::Error,
    },
}

/// Describes the driver of a device.
fn described(driver: Option<&str>) -> String {
    driver.map_or_else(
        || "has no driver".to_owned(),
        |driver| format!("to `{driver}`"),
    )
}

impl VfioFilesError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound { .. } => ErrorCode::HostDeviceNotFound,
            Self::NotBound { .. } | Self::NoIommu { .. } => ErrorCode::HostDeviceNotReady,
            Self::Open { .. } => ErrorCode::HostDeviceNotUsable,
        }
    }

    /// Returns the fix, if the host can be changed so that the operation succeeds.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::NotBound { address, driver } => {
                let device = format!("/sys/bus/pci/devices/{address}");
                let unbind = if driver.is_some() {
                    format!("echo {address} > {device}/driver/unbind; ")
                } else {
                    String::new()
                };
                Some(format!(
                    "bind it as root, after which the host can no longer use it: modprobe vfio-pci; \
                     echo vfio-pci > {device}/driver_override; {unbind}\
                     echo {address} > /sys/bus/pci/drivers_probe"
                ))
            }
            Self::NoIommu { .. } => Some(
                "enable VT-d or AMD-Vi in the firmware settings of the host, and boot an Intel \
                 host with `intel_iommu=on`"
                    .to_owned(),
            ),
            Self::NotFound { .. } | Self::Open { .. } => None,
        }
    }
}
