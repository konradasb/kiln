//! The errors of hotplug.

use kiln_error_codes::ErrorCode;
use kiln_spec::SpecError;
use thiserror::Error;

use crate::MachineError;
use crate::lifecycle::VmState;

/// The reason why a device cannot be added or removed.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum HotplugError {
    /// The VM was not created for hotplug.
    #[error("the VM does not support hotplug")]
    NotHotpluggable,
    /// The guest is not running.
    #[error("the VM is {state}, and devices can be changed only in a running or paused VM")]
    NoGuest {
        /// The state of the VM.
        state: VmState,
    },
    /// A snapshot is in progress, and a new device would contradict it.
    #[error("a snapshot of the VM is in progress")]
    SnapshotInProgress,
    /// A debugger is attached to the VM, and controls when the guest runs.
    #[error("a debugger is attached to the VM")]
    DebuggerAttached,
    /// The device does not exist.
    #[error("the VM has no {kind} `{id}`; it has {known}")]
    NoDevice {
        /// The kind of the device.
        kind: &'static str,
        /// The requested ID.
        id: String,
        /// The existing IDs.
        known: String,
    },
    /// The VM already has a device with this ID.
    #[error("the VM already has a device with the ID `{id}`")]
    Exists {
        /// The ID.
        id: String,
    },
    /// The disk has layers, whose files cannot be passed.
    #[error("a disk with `layers` cannot be added to a running VM")]
    Layers,
    /// The image of the disk consists of several files, and the client passes only one.
    #[error(
        "a disk with `referenced_files` cannot be added to a running VM; convert its image with `kiln \
         disk convert`"
    )]
    ReferencedFiles,
    /// The network has a wrong number of files for vhost-net.
    #[error(
        "the network card requires {expected} open files of vhost-net, but its network has {given}"
    )]
    Vhost {
        /// The number of queue pairs, or 0 if the card does not have `vhost`.
        expected: usize,
        /// The number of files.
        given: usize,
    },
    /// The network has another number of queue pairs than the spec of the card.
    #[error("the network card has {expected} queue pairs, but its network has {given}")]
    Queues {
        /// The number of queue pairs in the spec.
        expected: u32,
        /// The number of queue pairs of the network.
        given: usize,
    },
    /// The spec of the device is invalid, or contradicts the spec of the VM.
    #[error(transparent)]
    Invalid(#[from] SpecError),
    /// The host cannot provide the device.
    #[error(transparent)]
    Machine(#[from] MachineError),
    /// The machine has failed, and the VM has stopped.
    #[error("the VM has stopped")]
    Ended,
}

impl HotplugError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotHotpluggable => ErrorCode::NotHotpluggable,
            Self::NoGuest { .. } | Self::Ended => ErrorCode::StateNotAllowed,
            Self::SnapshotInProgress => ErrorCode::SnapshotInProgress,
            Self::DebuggerAttached => ErrorCode::DebuggerAttached,
            Self::NoDevice { .. } => ErrorCode::DeviceNotFound,
            Self::Exists { .. } => ErrorCode::DeviceExists,
            Self::Layers | Self::ReferencedFiles | Self::Queues { .. } | Self::Vhost { .. } => {
                ErrorCode::InvalidValue
            }
            Self::Invalid(error) => error.code(),
            Self::Machine(error) => error.code(),
        }
    }

    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::NotHotpluggable => {
                Some("create the VM with `lifecycle.hotplug = true` in its spec".to_owned())
            }
            Self::Invalid(error) => error.fix(),
            Self::Machine(error) => error.fix(),
            _ => None,
        }
    }
}
