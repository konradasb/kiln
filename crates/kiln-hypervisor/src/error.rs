//! Errors of the hypervisor.

use std::io;

use kiln_memory::MemoryError;
use kiln_units::{ByteSize, GuestAddress};
use thiserror::Error;

/// An error of the hypervisor.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum HypervisorError {
    /// The hypervisor is not available.
    #[error("cannot open {interface}: {source}")]
    Open {
        /// The name of its interface, such as `/dev/kvm`.
        interface: &'static str,
        /// The cause.
        source: io::Error,
    },
    /// The hypervisor is too old for Kiln, or was built without a required feature.
    #[error("the hypervisor of this host does not support {capability}")]
    MissingCapability {
        /// The name of the capability.
        capability: &'static str,
    },
    /// The kernel of the host has pages of an unsupported size.
    #[error("the kernel of this host has pages of {size}, but Kiln requires pages of 4 KiB")]
    PageSize {
        /// The page size of the host.
        size: ByteSize,
    },
    /// The hypervisor rejected a request.
    #[error("the hypervisor cannot {action}: {source}")]
    Refused {
        /// The requested action.
        action: &'static str,
        /// The cause.
        source: io::Error,
    },
    /// A memory range does not exist.
    #[error("cannot map guest memory that does not exist: {0}")]
    NotThere(#[from] MemoryError),
    /// The number of memory ranges exceeds the limit of the hypervisor.
    #[error("the guest has too many memory ranges")]
    TooManyMemoryRanges,
    /// A change of the guest memory failed halfway, and the host could not undo the first half. The
    /// vCPUs and the devices of the host no longer access the same memory, so the VM must end.
    #[error("{source}, and the host cannot undo the change of the guest memory: {refusal}")]
    MemoryNotRestored {
        /// The reason why the change failed.
        source: Box<HypervisorError>,
        /// The reason why the host could not undo it.
        refusal: Box<HypervisorError>,
    },
    /// The number of `cpuid` leaves exceeds the limit of the hypervisor.
    #[error("{count} CPUID leaves exceed the limit of the hypervisor")]
    TooManyCpuidLeaves {
        /// The number of leaves.
        count: usize,
    },
    /// The hypervisor does not support a model-specific register, or rejected its value.
    #[error("the hypervisor cannot {action} the model-specific register {index:#x}")]
    ModelRegister {
        /// The access: `read` or `write`.
        action: &'static str,
        /// The index of the register.
        index: u32,
    },
    /// The hypervisor does not support a register, or rejected its value.
    #[cfg(target_arch = "aarch64")]
    #[error("the hypervisor cannot {action} the register {id}")]
    Register {
        /// The access: `read` or `write`.
        action: &'static str,
        /// The ID of the register.
        id: crate::RegisterId,
    },
    /// A saved vCPU state is invalid.
    #[error("the vCPU state is invalid: {part}")]
    InvalidState {
        /// The invalid part.
        part: &'static str,
    },
    /// The guest expects a TSC frequency that differs from the frequency of the host.
    #[error(
        "the guest requires a processor counter of {guest_khz} kHz, but the counter of this host \
         has {host_khz} kHz and cannot be scaled"
    )]
    CounterFrequency {
        /// The frequency that the guest expects.
        guest_khz: u32,
        /// The frequency of the host.
        host_khz: u32,
    },
    /// The number of interrupt routes exceeds the limit of the hypervisor.
    #[error("{count} interrupt routes exceed the limit of the hypervisor")]
    TooManyInterruptRoutes {
        /// The number of routes.
        count: usize,
    },
    /// The processor rejected the state of a vCPU.
    #[error(
        "the processor cannot enter the guest (hardware reason {reason:#x}, host CPU {processor})"
    )]
    EntryRefused {
        /// The reason code of the processor.
        reason: u64,
        /// The number of the host CPU. Linux before 5.9 does not report it, and the number is 0.
        processor: u32,
    },
    /// The hypervisor could not emulate an operation of the guest.
    #[error("the hypervisor cannot emulate an operation of the guest (internal error {code})")]
    NotEmulated {
        /// The error code of the hypervisor.
        code: u32,
    },
    /// The host cannot provide memory that the guest accessed, at an unknown address.
    #[error("the host cannot provide the memory of the guest: {source}")]
    UnreadableMemory {
        /// The cause.
        source: io::Error,
    },
    /// The host cannot provide the memory at an address in RAM.
    #[error("the host cannot provide the guest memory at {address}")]
    MemoryFault {
        /// The guest address.
        address: GuestAddress,
    },
    /// A vCPU stopped for a reason that Kiln does not support.
    #[error("a vCPU stopped for an unexpected reason: {reason}")]
    UnexpectedStop {
        /// The exit reason of the hypervisor.
        reason: String,
    },
}

impl HypervisorError {
    /// Returns whether a vCPU stopped because the host cannot provide the content of guest memory.
    #[must_use]
    pub fn is_unreadable_memory(&self) -> bool {
        matches!(
            self,
            Self::MemoryFault { .. } | Self::UnreadableMemory { .. }
        )
    }
}
