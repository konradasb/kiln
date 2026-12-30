//! The interrupts of the VM: the pins, and the frame that receives messages.
//!
//! The framework emulates a `GICv3` in the kernel. Unlike that of KVM, it has no interrupt
//! translation service, but a `GICv2m` frame: a message contains the number of a shared interrupt.

use kiln_hypervisor::{INTERRUPT_PINS, InterruptMessage, MessageController};
use kiln_units::GuestAddress;

/// The number of the first shared interrupt, which belongs to the first pin.
const FIRST_SHARED_INTERRUPT: u32 = 32;

/// The first interrupt for messages, after those of the pins.
const FIRST_MESSAGE: u16 = 64;

/// The number of interrupts for messages. The last shared interrupt, 1019, is not among them:
/// Linux refuses a frame with it.
const MESSAGE_COUNT: u16 = 1019 - FIRST_MESSAGE;

/// The offset of the register that receives messages in the frame (`GICM_SET_SPI_NSR`).
const MESSAGE_REGISTER: u64 = 0x40;

/// The register of the distributor that enables the first 32 shared interrupts (`GICD_ISENABLER1`).
pub(crate) const ENABLED_PINS: u16 = 0x104;

/// Returns the interrupts for messages: the first one, and their number.
pub(crate) const fn message_interrupts() -> (u16, u16) {
    (FIRST_MESSAGE, MESSAGE_COUNT)
}

/// Returns the description of the frame.
pub(crate) const fn message_controller() -> MessageController {
    MessageController::Frame {
        first_interrupt: FIRST_MESSAGE,
        interrupt_count: MESSAGE_COUNT,
    }
}

/// Returns the interrupt of a pin, or `None` if the pin does not exist.
pub(crate) fn pin_interrupt(pin: u32) -> Option<u32> {
    (pin < INTERRUPT_PINS).then_some(pin.saturating_add(FIRST_SHARED_INTERRUPT))
}

/// Returns the address and the interrupt of a message, or `None` if the guest has programmed a
/// message for another address or an interrupt that is not available for messages.
pub(crate) fn message_interrupt(
    frame: GuestAddress,
    message: InterruptMessage,
) -> Option<(GuestAddress, u32)> {
    let register = frame.as_u64().checked_add(MESSAGE_REGISTER)?;
    let offset = message.data.checked_sub(FIRST_MESSAGE.into())?;
    let is_valid = message.address == register && offset < MESSAGE_COUNT.into();
    is_valid.then_some((GuestAddress::new(register), message.data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_messages_to_the_frame_raise_interrupts() {
        let frame = GuestAddress::new(0x0808_0000);
        let interrupt = |address, data| {
            let message = InterruptMessage {
                address,
                data,
                device_id: 0,
            };
            message_interrupt(frame, message).map(|(_, interrupt)| interrupt)
        };
        assert_eq!(interrupt(0x0808_0040, 64), Some(64));
        assert_eq!(interrupt(0x0808_0040, 1018), Some(1018));
        // The interrupts of the pins, and those after the frame.
        assert_eq!(interrupt(0x0808_0040, 63), None);
        assert_eq!(interrupt(0x0808_0040, 1019), None);
        assert_eq!(interrupt(0x0808_0040, u32::MAX), None);
        assert_eq!(interrupt(0x0808_0044, 64), None);
        assert_eq!(interrupt(u64::MAX, 64), None);
    }

    #[test]
    fn pins_have_the_first_shared_interrupts() {
        assert_eq!(pin_interrupt(0), Some(32));
        assert_eq!(pin_interrupt(31), Some(63));
        assert_eq!(pin_interrupt(32), None);
        assert_eq!(pin_interrupt(u32::MAX), None);
    }
}
