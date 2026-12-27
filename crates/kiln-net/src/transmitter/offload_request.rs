//! The validation of the virtio header of a transmitted frame.
//!
//! With offloads, the driver leaves the checksum and the segmentation of a frame to the host. The
//! header specifies where the checksum starts, where to write it, and the size of the segments. The
//! host kernel validates these values too, but its code for them is complex and serves many
//! devices. The device therefore refuses every request that no correct driver makes.

/// The size of the header, `struct virtio_net_hdr_v1`.
pub(super) const HEADER_SIZE: usize = 12;

/// The size of an Ethernet header.
const ETHERNET_HEADER: usize = 14;

/// The size of a checksum.
const CHECKSUM: usize = 2;

/// `VIRTIO_NET_HDR_F_NEEDS_CSUM`: the host completes the checksum.
const NEEDS_CHECKSUM: u8 = 1;

/// `VIRTIO_NET_HDR_GSO_NONE`: the frame is not segmented.
const NO_SEGMENTATION: u8 = 0;

/// `VIRTIO_NET_HDR_GSO_ECN`: the TCP segments have ECN. This is a flag beside the kind.
const HAS_CONGESTION_NOTIFICATION: u8 = 0x80;

/// The kinds of segmentation that the device can offer: TCP over IPv4 and over IPv6, and UDP
/// (`VIRTIO_NET_HDR_GSO_TCPV4`, `VIRTIO_NET_HDR_GSO_TCPV6` and `VIRTIO_NET_HDR_GSO_UDP_L4`).
const SEGMENTATIONS: [u8; 3] = [1, 4, 5];

/// Returns whether the host can process the offload request in this header. `size` is the size of
/// the frame without the header.
pub(super) fn is_valid(header: &[u8; HEADER_SIZE], size: usize) -> bool {
    let [flags, segmentation, rest @ ..] = *header;
    let [h0, h1, s0, s1, start0, start1, offset0, offset1, ..] = rest;
    let number = |low, high| usize::from(u16::from_le_bytes([low, high]));
    let needs_checksum = flags & NEEDS_CHECKSUM != 0;
    if needs_checksum {
        let start = number(start0, start1);
        // The sum of three 16-bit numbers cannot overflow.
        let end = start
            .saturating_add(number(offset0, offset1))
            .saturating_add(CHECKSUM);
        if start < ETHERNET_HEADER || end > size {
            return false;
        }
    }
    if segmentation == NO_SEGMENTATION {
        return true;
    }
    // Each segment gets a checksum of its own, so the host must know its position.
    let (headers, segment) = (number(h0, h1), number(s0, s1));
    let kind = segmentation & !HAS_CONGESTION_NOTIFICATION;
    needs_checksum && SEGMENTATIONS.contains(&kind) && headers <= size && segment > 0
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Returns a header with these fields.
    fn header(flags: u8, kind: u8, fields: [u16; 4]) -> [u8; HEADER_SIZE] {
        let mut header = [0; HEADER_SIZE];
        header[0] = flags;
        header[1] = kind;
        let (places, _) = header[2..10].as_chunks_mut();
        for (place, field) in places.iter_mut().zip(fields) {
            *place = field.to_le_bytes();
        }
        header
    }

    #[test]
    fn the_requests_of_linux_are_valid() {
        assert!(is_valid(&header(0, 0, [0; 4]), 60));
        // TCP over IPv4, in one segment and in several ones.
        assert!(is_valid(&header(1, 0, [0, 0, 34, 16]), 54));
        assert!(is_valid(&header(1, 1, [66, 1448, 34, 16]), 65000));
        assert!(is_valid(&header(1, 0x81, [66, 1448, 34, 16]), 65000));
        // TCP and UDP over IPv6.
        assert!(is_valid(&header(1, 4, [86, 1428, 54, 16]), 65000));
        assert!(is_valid(&header(1, 5, [62, 1400, 54, 6]), 65000));
    }

    #[test]
    fn a_checksum_outside_of_the_frame_is_refused() {
        assert!(is_valid(&header(1, 0, [0, 0, 34, 16]), 52));
        assert!(!is_valid(&header(1, 0, [0, 0, 34, 16]), 51));
        assert!(!is_valid(&header(1, 0, [0, 0, 13, 16]), 60));
        assert!(!is_valid(&header(1, 0, [0, 0, 34, u16::MAX]), 65000));
        assert!(!is_valid(&header(1, 0, [0, 0, u16::MAX, u16::MAX]), 65550));
    }

    #[test]
    fn an_impossible_segmentation_is_refused() {
        // No checksum, no segment size, headers beyond the frame, and unknown kinds.
        assert!(!is_valid(&header(0, 1, [66, 1448, 34, 16]), 65000));
        assert!(!is_valid(&header(1, 1, [66, 0, 34, 16]), 65000));
        assert!(!is_valid(&header(1, 1, [66, 1448, 34, 16]), 65));
        for kind in [2, 3, 6, 0x7f, 0x80] {
            assert!(!is_valid(&header(1, kind, [66, 1448, 34, 16]), 65000));
        }
    }

    proptest! {
        #[test]
        fn a_valid_checksum_is_within_the_frame(header: [u8; HEADER_SIZE], size in 0_usize..70_000) {
            if is_valid(&header, size) && header[0] & NEEDS_CHECKSUM != 0 {
                let number = |at: usize| usize::from(u16::from_le_bytes([header[at], header[at + 1]]));
                prop_assert!(number(6) + number(8) + CHECKSUM <= size);
            }
        }
    }
}
