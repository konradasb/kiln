//! A PCI function of the host, as this crate uses it. A test replaces it by a model.

use std::fmt::Debug;
use std::io;
use std::ops::Range;
use std::sync::Arc;

use kiln_memory::DeviceMemory;
use vmm_sys_util::eventfd::EventFd;

/// The registers of a function: a BAR or the configuration space.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Registers {
    /// The BAR with this index, below 6.
    Bar(usize),
    /// The configuration space.
    Configuration,
}

/// The size of registers, and the parts that a guest can access directly.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RegisterArea {
    /// The size in bytes, or 0 if the registers do not exist.
    pub size: u64,
    /// The mappable ranges, in ascending order. All bounds are multiples of the page size.
    pub mappable: Vec<Range<u64>>,
}

/// The types of interrupts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InterruptKind {
    /// One level-triggered interrupt over a pin (`INTx`).
    Pin,
    /// MSI.
    Msi,
    /// MSI-X.
    Msix,
}

/// A PCI function of the host.
pub trait HostFunction: Debug + Send + Sync {
    /// Returns the size of registers and their mappable parts.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the request.
    fn area(&self, registers: Registers) -> io::Result<RegisterArea>;

    /// Reads registers.
    ///
    /// # Errors
    ///
    /// Fails if the function does not respond, for example because the guest has disabled its BARs.
    fn read(&self, registers: Registers, offset: u64, data: &mut [u8]) -> io::Result<()>;

    /// Writes registers.
    ///
    /// # Errors
    ///
    /// Fails if the function does not respond.
    fn write(&self, registers: Registers, offset: u64, data: &[u8]) -> io::Result<()>;

    /// Maps a mappable range of a BAR.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the request.
    fn map(&self, bar: usize, range: &Range<u64>) -> io::Result<DeviceMemory>;

    /// Lets the function signal these events, one for each of its first interrupts of a type.
    /// Without events, the interrupts of this type are disabled. Only one type can be enabled.
    ///
    /// # Errors
    ///
    /// Fails if the host has no free interrupts.
    fn set_interrupts(&self, kind: InterruptKind, events: &[Arc<EventFd>]) -> io::Result<()>;

    /// Allows the pin to signal its event again. The function masks it with each signal.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the request.
    fn unmask_pin(&self) -> io::Result<()>;

    /// Resets the function. This has no effect if the function has no reset.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the request.
    fn reset(&self) -> io::Result<()>;
}
