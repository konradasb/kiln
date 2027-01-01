//! The errors of vCPU threads.

use kiln_confinement::ConfinementError;
use kiln_hypervisor::HypervisorError;
use thiserror::Error;

/// An error of a vCPU thread.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum VcpuThreadError {
    /// The host cannot create a thread.
    #[error("cannot start the thread of vCPU {vcpu_index}: {source}")]
    Start {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The reason.
        source: std::io::Error,
    },
    /// The hypervisor cannot create a vCPU in its thread, or the thread cannot be prepared for
    /// interruptions.
    #[error("cannot prepare vCPU {vcpu_index}: {source}")]
    Prepare {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The reason.
        source: HypervisorError,
    },
    /// A thread cannot be interrupted.
    #[error("cannot interrupt vCPU {vcpu_index}: {source}")]
    Interrupt {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The reason.
        source: HypervisorError,
    },
    /// A thread cannot be confined.
    #[error(transparent)]
    Confinement(#[from] ConfinementError),
    /// The initial state of a vCPU cannot be restored.
    #[error("cannot reset vCPU {vcpu_index}: {source}")]
    Reset {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The reason.
        source: HypervisorError,
    },
    /// A vCPU cannot be withheld from the guest, or made available again.
    #[error("cannot change the availability of vCPU {vcpu_index}: {source}")]
    Withhold {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The reason.
        source: HypervisorError,
    },
    /// The state of a vCPU cannot be read.
    #[error("cannot save vCPU {vcpu_index}: {source}")]
    Save {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The reason.
        source: HypervisorError,
    },
    /// The saved state of a vCPU cannot be restored.
    #[error("cannot restore vCPU {vcpu_index}: {source}")]
    Restore {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The reason.
        source: HypervisorError,
    },
    /// The host refuses the settings of a debugger for a vCPU.
    #[error("cannot debug vCPU {vcpu_index}: {source}")]
    Debug {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The reason.
        source: HypervisorError,
    },
    /// A thread does not respond.
    #[error("the thread of vCPU {vcpu_index} does not respond")]
    Unresponsive {
        /// The index of the vCPU.
        vcpu_index: usize,
    },
}
