//! The length prefix of gvproxy on its standard streams: a little-endian `u16`.

/// The size of the prefix.
pub(super) const PREFIX_SIZE: usize = 2;

/// The size of the largest valid frame, which the prefix limits. It has room for a packet of
/// [`FrameStream::MTU`](super::FrameStream::MTU) with an Ethernet header.
pub(super) const MAX_FRAME_SIZE: usize = 65_535;

/// Returns the prefix of a frame with this size, unless the prefix cannot represent the size.
pub(super) fn to_prefix(size: usize) -> Option<[u8; PREFIX_SIZE]> {
    u16::try_from(size).ok().map(u16::to_le_bytes)
}

/// Returns the size of the frame that follows a prefix.
pub(super) fn size_from(prefix: [u8; PREFIX_SIZE]) -> usize {
    usize::from(u16::from_le_bytes(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prefix_has_the_byte_order_of_the_network_stack() {
        assert_eq!(to_prefix(65_520), Some([0xf0, 0xff]));
        assert_eq!(size_from([0xf0, 0xff]), 65_520);
    }
}
