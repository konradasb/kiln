//! Notifications that do not stop a vCPU: doorbells from the guest, and interrupts to the guest.

use kiln_units::GuestAddress;

/// A guest write that signals an event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Doorbell {
    /// The address of the write.
    pub address: DoorbellAddress,
    /// The value of the write.
    pub value: DoorbellValue,
}

/// The address of a doorbell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DoorbellAddress {
    /// A guest memory address.
    Memory(GuestAddress),
    /// An I/O port.
    Port(u16),
}

/// The values that trigger a doorbell. Several doorbells can have the same address if their values
/// differ.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DoorbellValue {
    /// Any value of any width.
    Any,
    /// This 16-bit value.
    U16(u16),
    /// This 32-bit value.
    U32(u32),
}

/// The number of an interrupt line of the hypervisor (global system interrupt). A route defines its
/// interrupt.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Gsi(pub u32);

/// The assignment of an interrupt to an interrupt line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InterruptRoute {
    /// The interrupt line.
    pub gsi: Gsi,
    /// The message for the interrupt controller.
    pub message: InterruptMessage,
}

/// A message-signalled interrupt (MSI), as programmed by the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InterruptMessage {
    /// The address, which determines the destination vCPU.
    pub address: u64,
    /// The data, which determines the interrupt vector.
    pub data: u32,
    /// The ID of the device that sends the message. A PCI device uses its requester ID. On aarch64,
    /// the interrupt translation service (ITS) has a table of interrupts for each ID. x86-64
    /// ignores the ID.
    pub device_id: u32,
}
