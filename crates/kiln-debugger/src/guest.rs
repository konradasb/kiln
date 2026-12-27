//! The stopped guest, as the debugger sees it.

use kiln_units::GuestAddress;
use thiserror::Error;

use crate::{Architecture, HardwareSlots, Registers};

/// A guest whose vCPUs are all stopped.
pub trait Guest {
    /// Returns the architecture of the vCPUs.
    fn architecture(&self) -> Architecture;

    /// Returns the indexes of the vCPUs that the guest may use, in ascending order.
    fn vcpus(&self) -> Vec<usize>;

    /// Returns the registers of a vCPU.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor cannot read them.
    fn registers(&mut self, vcpu: usize) -> Result<Registers, GuestError>;

    /// Changes the registers of a vCPU.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects a value, or if a register cannot be changed.
    fn set_registers(&mut self, vcpu: usize, registers: &Registers) -> Result<(), GuestError>;

    /// Reads guest memory by physical address.
    ///
    /// # Errors
    ///
    /// Fails if the range is not entirely in RAM.
    fn read_memory(&self, address: GuestAddress, bytes: &mut [u8]) -> Result<(), GuestError>;

    /// Writes guest memory by physical address. The bytes can be instructions.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the range is not entirely in RAM.
    fn write_memory(&self, address: GuestAddress, bytes: &[u8]) -> Result<(), GuestError>;

    /// Returns the number of hardware breakpoints of each vCPU.
    fn hardware_slots(&mut self) -> HardwareSlots;
}

/// The reason why the guest cannot be read or changed.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum GuestError {
    /// The memory does not exist, or is not mapped.
    #[error("the guest has no memory at this address")]
    NoMemory,
    /// The value or the register is invalid.
    #[error("the value or the register is invalid")]
    Invalid,
    /// The vCPUs have too few hardware breakpoints.
    #[error("too many breakpoints")]
    TooManyBreakpoints,
    /// The processor does not support this kind of breakpoint.
    #[error("the processor does not support this kind of breakpoint")]
    NotSupported,
    /// The hypervisor has rejected the request.
    #[error("the hypervisor has rejected the request")]
    Refused,
}
