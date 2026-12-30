//! The pending exceptions and interrupts of a vCPU.

use serde::{Deserialize, Serialize};

/// The pending exceptions and interrupts. The values are the values of KVM. Most of them are flags.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingEvents {
    /// The exception.
    pub exception: Exception,
    /// The maskable interrupt.
    pub interrupt: Interrupt,
    /// The non-maskable interrupt (NMI).
    pub non_maskable: NonMaskableInterrupt,
    /// The system management mode (SMM).
    pub system_management: SystemManagement,
}

/// An exception.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    /// Whether the exception will be delivered at the next guest entry.
    pub injected: u8,
    /// The vector number.
    pub vector: u8,
    /// Whether the exception has an error code.
    pub has_error_code: u8,
    /// The error code.
    pub error_code: u32,
}

/// A maskable interrupt.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Interrupt {
    /// Whether the interrupt will be delivered at the next guest entry.
    pub injected: u8,
    /// The vector number.
    pub vector: u8,
    /// Whether an instruction caused the interrupt.
    pub soft: u8,
    /// Whether the last instruction delays interrupts until after the next instruction.
    pub shadow: u8,
}

/// A non-maskable interrupt.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NonMaskableInterrupt {
    /// Whether the NMI will be delivered at the next guest entry.
    pub injected: u8,
    /// The number of pending NMIs.
    pub pending: u8,
    /// Whether NMIs are blocked, because the guest is handling one.
    pub masked: u8,
}

/// The state of the system management mode, which is entered by a system management interrupt
/// (SMI).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SystemManagement {
    /// Whether the vCPU is in this mode.
    pub active: u8,
    /// Whether an SMI is pending.
    pub pending: u8,
    /// Whether the vCPU entered the mode while it handled an NMI.
    pub inside_non_maskable: u8,
    /// Whether another vCPU has requested a reset in the meantime.
    pub latched_reset: u8,
}
