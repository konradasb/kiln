//! Error of a jail that could not be set up.

use std::io;
use std::path::PathBuf;

use kiln_error_codes::ErrorCode;
use kiln_units::PciAddress;
use thiserror::Error;

/// Error of a jail that could not be set up.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum JailError {
    /// The process does not run as root.
    #[error("only root can create a jail")]
    NotRoot,
    /// The new root directory could not be entered or populated.
    #[error("cannot {action} {}: {source}", path.display())]
    Root {
        /// The action that failed.
        action: &'static str,
        /// The file or directory that it was for.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// A PCI device does not exist on the host.
    #[error("the host has no PCI device {address}")]
    NoPciDevice {
        /// The address.
        address: PciAddress,
    },
    /// The control group could not be created, limited or joined.
    #[error("cannot {action} {}: {source}", path.display())]
    ControlGroup {
        /// The action that failed.
        action: &'static str,
        /// The file or directory of the control group.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// A namespace could not be created or entered.
    #[error("cannot enter {namespace}: {source}")]
    Namespace {
        /// The namespace.
        namespace: String,
        /// The cause.
        source: io::Error,
    },
    /// The process could not drop its privileges, or could not execute the program.
    #[error("cannot {action}: {source}")]
    Privileges {
        /// The action that failed.
        action: &'static str,
        /// The cause.
        source: io::Error,
    },
}

impl JailError {
    /// Returns the code of the error.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotRoot => ErrorCode::JailNeedsRoot,
            Self::Root { .. } => ErrorCode::JailRootNotUsable,
            Self::NoPciDevice { .. } => ErrorCode::HostDeviceNotFound,
            Self::ControlGroup { .. } => ErrorCode::JailControlGroupNotUsable,
            Self::Namespace { .. } => ErrorCode::JailNamespaceNotEntered,
            Self::Privileges { .. } => ErrorCode::JailRightsNotDropped,
        }
    }

    /// Returns the error for a program that cannot be executed.
    #[cfg(target_os = "linux")]
    pub(crate) fn execution(source: io::Error) -> Self {
        Self::Privileges {
            action: "execute Kiln in the jail",
            source,
        }
    }
}
