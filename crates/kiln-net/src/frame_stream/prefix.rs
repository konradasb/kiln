//! The length prefix of passt and of QEMU's `stream` network backend: a big-endian `u32`.

/// The size of the prefix.
pub(super) const PREFIX_SIZE: usize = 4;

/// The size of the largest valid frame: a 64 KiB packet with an Ethernet header and a VLAN tag.
pub(super) const MAX_FRAME_SIZE: usize = 65_536 + 18;

/// Returns the prefix of a frame with this size, unless the prefix cannot represent the size.
pub(super) fn to_prefix(size: usize) -> Option<[u8; PREFIX_SIZE]> {
    u32::try_from(size).ok().map(u32::to_be_bytes)
}

/// Returns the size of the frame that follows a prefix.
pub(super) fn size_from(prefix: [u8; PREFIX_SIZE]) -> usize {
    usize::try_from(u32::from_be_bytes(prefix)).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prefix_has_the_byte_order_of_the_network_stack() {
        assert_eq!(to_prefix(MAX_FRAME_SIZE), Some([0, 1, 0, 18]));
        assert_eq!(size_from([0, 1, 0, 18]), MAX_FRAME_SIZE);
    }
}
