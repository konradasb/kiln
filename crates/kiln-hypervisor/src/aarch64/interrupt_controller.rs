//! The kind of the interrupt controller, and its place in the guest address space.

use kiln_units::{ByteSize, GuestAddress};

/// The guest addresses of a `GICv3`. All of them must be multiples of 64 KiB.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GicAddresses {
    /// The distributor, which routes the shared interrupts.
    pub distributor: GuestAddress,
    /// The redistributors. Each vCPU has one, and they are adjacent.
    pub redistributors: GuestAddress,
    /// The part that receives message-signalled interrupts, as [`MessageController`] describes.
    pub message_controller: GuestAddress,
}

impl GicAddresses {
    /// The size of the distributor.
    pub const DISTRIBUTOR_SIZE: ByteSize = ByteSize::from_kib(64);

    /// The size of the redistributor of one vCPU.
    pub const REDISTRIBUTOR_SIZE: ByteSize = ByteSize::from_kib(128);
}

/// The part of the interrupt controller that receives message-signalled interrupts. The hypervisor
/// determines its kind, and the firmware tables describe it to the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageController {
    /// An interrupt translation service (ITS). The guest maps each message of each device to an
    /// interrupt.
    TranslationService,
    /// A `GICv2m` frame. The content of a message is the ID of a shared interrupt.
    Frame {
        /// The ID of the first interrupt that the guest can use for messages, at least 32.
        first_interrupt: u16,
        /// The number of these interrupts.
        interrupt_count: u16,
    },
}

impl MessageController {
    /// Returns the size of the registers.
    #[must_use]
    pub const fn size(self) -> ByteSize {
        match self {
            Self::TranslationService => ByteSize::from_kib(128),
            Self::Frame { .. } => ByteSize::from_kib(64),
        }
    }
}
