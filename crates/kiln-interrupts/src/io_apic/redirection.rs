//! The redirection entry of an I/O APIC line.

use kiln_hypervisor::InterruptMessage;
use serde::{Deserialize, Serialize};

/// The writable bits of the lower half. The guest cannot write the delivery status and the remote
/// IRR. Both always read as zero: a line sends its message at once, and Kiln does not know whether
/// the guest has already received a level-triggered interrupt. Linux then assumes that it has.
const WRITABLE_LOWER: u32 = 0x0001_afff;

/// The writable bits of the upper half: the destination.
const WRITABLE_UPPER: u32 = 0xff00_0000;

/// The bit that masks the line.
const MASKED: u32 = 1 << 16;

/// The bits that have the same position in the data of a message: the vector, the delivery mode and
/// the trigger mode.
const MESSAGE_DATA: u32 = 0x87ff;

/// The bit that selects level-triggered mode.
const LEVEL_TRIGGERED: u32 = 1 << 15;

/// The bit that selects a logical destination.
const LOGICAL_DESTINATION: u32 = 1 << 11;

/// The bit in the address of a message that selects a logical destination.
const LOGICAL_DESTINATION_IN_ADDRESS: u64 = 1 << 2;

/// The base address of interrupt messages. The destination is in bits 12 to 19.
const MESSAGE_ADDRESS: u64 = 0xfee0_0000;

/// The redirection entry of a line, which the guest programs in two registers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Redirection {
    /// The lower half.
    lower: u32,
    /// The upper half.
    upper: u32,
}

/// A line is masked after a reset.
impl Default for Redirection {
    fn default() -> Self {
        Self {
            lower: MASKED,
            upper: 0,
        }
    }
}

impl Redirection {
    /// Returns the lower half.
    pub(super) fn lower(self) -> u32 {
        self.lower
    }

    /// Returns the upper half.
    pub(super) fn upper(self) -> u32 {
        self.upper
    }

    /// Writes the lower half.
    pub(super) fn set_lower(&mut self, value: u32) {
        self.lower = value & WRITABLE_LOWER;
    }

    /// Writes the upper half.
    pub(super) fn set_upper(&mut self, value: u32) {
        self.upper = value & WRITABLE_UPPER;
    }

    /// Returns whether the line is in level-triggered mode and has this vector.
    pub(super) fn is_level_triggered_with(self, vector: u8) -> bool {
        let [own, ..] = self.lower.to_le_bytes();
        self.lower & LEVEL_TRIGGERED != 0 && own == vector
    }

    /// Returns the message that the line sends, or `None` if the line is masked.
    pub(super) fn message(self) -> Option<InterruptMessage> {
        if self.lower & MASKED != 0 {
            return None;
        }
        let [.., destination] = self.upper.to_le_bytes();
        let mut address = MESSAGE_ADDRESS | u64::from(destination) << 12;
        if self.lower & LOGICAL_DESTINATION != 0 {
            address |= LOGICAL_DESTINATION_IN_ADDRESS;
        }
        Some(InterruptMessage {
            address,
            data: self.lower & MESSAGE_DATA,
            device_id: 0,
        })
    }
}
