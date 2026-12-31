//! The properties of the device types that a back end can implement.
//!
//! The front end passes most features and registers on without knowing them. This module contains
//! the exceptions.

use kiln_virtio::{DeviceKind, features};

/// The first feature bit that does not belong to the device type.
const FIRST_COMMON_FEATURE: u32 = 24;

/// The features of a network card: `VIRTIO_NET_F_MAC` and `VIRTIO_NET_F_STATUS`. Most back ends
/// for networks do not provide a configuration space, so the front end does.
pub(crate) const NETWORK_REGISTERS: u64 = 1 << 5 | 1 << 16;

/// The size of the registers of a network card: the MAC address, the link state, the number of
/// queue pairs and the MTU.
const NETWORK_REGISTERS_SIZE: usize = 12;

/// `VIRTIO_NET_S_LINK_UP`.
const LINK_IS_UP: u16 = 1;

/// Returns the minimum number of queues of a device type, which is also the default.
#[must_use]
pub fn default_queue_count(kind: DeviceKind) -> u16 {
    match kind {
        // Receive and transmit, or requests and events.
        DeviceKind::Network
        | DeviceKind::Console
        | DeviceKind::Gpio
        // High-priority requests, and one queue for all others.
        | DeviceKind::FileSystem => 2,
        // Control requests, events, and one queue for commands.
        DeviceKind::Scsi | DeviceKind::Vsock => 3,
        // Control requests, events, playback and capture.
        DeviceKind::Sound => 4,
        DeviceKind::Block
        | DeviceKind::Entropy
        | DeviceKind::Balloon
        | DeviceKind::Memory
        | DeviceKind::I2c
        | DeviceKind::Pmem => 1,
    }
}

/// Returns whether a back end returns the chains of a queue in the order in which they became
/// available. A new back end can then continue at the first chain that the old one has not
/// returned.
pub(crate) fn is_in_order(kind: DeviceKind) -> bool {
    kind == DeviceKind::Network
}

/// Returns the features of the device type that are not offered, because the front end does not
/// implement its part of them.
fn unsupported_features(kind: DeviceKind) -> u64 {
    match kind {
        // Writes to the register `writeback`, two legacy features, and registers for zones beyond
        // the size that all back ends know.
        DeviceKind::Block => 1 << 11 | 1 << 0 | 1 << 7 | 1 << 17,
        // `VIRTIO_NET_F_MTU` needs a register that is unknown here. The others need a control
        // queue: guest offloads, the control queue itself, its commands and several queue pairs.
        // The front end offers the control queue and several pairs itself.
        DeviceKind::Network => 1 << 3 | 1 << 2 | 0b111_1111 << 17,
        // Writes to the emergency register.
        DeviceKind::Console => 1 << 2,
        _ => 0,
    }
}

/// Returns the part of a back end's features that the guest may use.
pub(crate) fn usable_features(kind: DeviceKind, offered: u64) -> u64 {
    let of_kind = (1_u64 << FIRST_COMMON_FEATURE).wrapping_sub(1) & !unsupported_features(kind);
    let of_queues = features::INDIRECT_DESCRIPTORS | features::EVENT_INDEX | features::VERSION_1;
    offered & (of_kind | of_queues)
}

/// Returns the size of the registers to request from a back end, in bytes. Some back ends reject a
/// request for more registers than they know.
pub(crate) fn registers_size(kind: DeviceKind) -> usize {
    match kind {
        DeviceKind::Block => 60,
        DeviceKind::FileSystem => 40,
        DeviceKind::Scsi => 36,
        DeviceKind::Sound => 12,
        DeviceKind::Console | DeviceKind::Gpio | DeviceKind::Vsock => 8,
        DeviceKind::Network
        | DeviceKind::Entropy
        | DeviceKind::Balloon
        | DeviceKind::Memory
        | DeviceKind::I2c
        | DeviceKind::Pmem => 0,
    }
}

/// Returns the registers of a network card with this MAC address and number of queue pairs. The
/// register for the pairs is zero if the card has only one, and does not offer `VIRTIO_NET_F_MQ`.
pub(crate) fn network_registers(mac_address: [u8; 6], pair_count: u16) -> Vec<u8> {
    let mut registers = mac_address.to_vec();
    registers.extend(LINK_IS_UP.to_le_bytes());
    let several = if pair_count > 1 { pair_count } else { 0 };
    registers.extend(several.to_le_bytes());
    registers.resize(NETWORK_REGISTERS_SIZE, 0);
    registers
}

/// Replaces the number of queues in the registers of a back end by the number that the guest has.
pub(crate) fn set_queue_count(kind: DeviceKind, registers: &mut [u8], count: u16) {
    let others = default_queue_count(kind).saturating_sub(1);
    let count = count.saturating_sub(others);
    let (offset, bytes) = match kind {
        DeviceKind::Block => (34, count.to_le_bytes().to_vec()),
        DeviceKind::FileSystem => (36, u32::from(count).to_le_bytes().to_vec()),
        DeviceKind::Scsi => (0, u32::from(count).to_le_bytes().to_vec()),
        _ => return,
    };
    for (register, byte) in registers.iter_mut().skip(offset).zip(bytes) {
        *register = byte;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_that_need_the_front_end_are_not_usable() {
        // The features for packed queues, among others, belong to no device type.
        let common = features::INDIRECT_DESCRIPTORS | features::EVENT_INDEX | features::VERSION_1;
        for (kind, unsupported) in [
            (DeviceKind::Block, &[0, 7, 11, 17][..]),
            (DeviceKind::Network, &[2, 3, 17, 18, 19, 20, 21, 22, 23]),
            (DeviceKind::Console, &[2]),
            (DeviceKind::Entropy, &[]),
        ] {
            let usable = usable_features(kind, u64::MAX);
            let of_kind = (0..24).filter(|bit| !unsupported.contains(bit));
            let expected = of_kind.fold(common, |features, bit| features | 1 << bit);
            assert_eq!(usable, expected, "{kind:?}");
            assert_eq!(usable_features(kind, 0), 0);
        }
    }

    #[test]
    fn only_a_card_with_several_queue_pairs_states_their_number() {
        let address = [2, 0, 0, 0, 0, 1];
        let with_pairs = |count: u8| [2, 0, 0, 0, 0, 1, 1, 0, count, 0, 0, 0];
        assert_eq!(network_registers(address, 1), with_pairs(0));
        assert_eq!(network_registers(address, 2), with_pairs(2));
    }
}
