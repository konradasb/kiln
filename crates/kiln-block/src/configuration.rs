//! The features of the device, and its configuration registers.

use std::mem::offset_of;

use zerocopy::{Immutable, IntoBytes};

use crate::request::MAX_CLEARED_SECTORS;

/// The maximum number of data buffers in a request: the maximum of a chain without the header and
/// the status.
const MAX_SEGMENTS: u32 = 254;

/// `VIRTIO_BLK_F_SEG_MAX`: the configuration contains the maximum number of data buffers.
pub(crate) const FEATURE_MAX_SEGMENTS: u64 = 1 << 2;

/// `VIRTIO_BLK_F_RO`: the disk is read-only.
pub(crate) const FEATURE_READ_ONLY: u64 = 1 << 5;

/// `VIRTIO_BLK_F_FLUSH`: the driver can request a flush. Without this feature, every write must be
/// durable at completion.
pub(crate) const FEATURE_FLUSH: u64 = 1 << 9;

/// `VIRTIO_BLK_F_DISCARD`: the driver can discard sectors.
pub(crate) const FEATURE_DISCARD: u64 = 1 << 13;

/// `VIRTIO_BLK_F_WRITE_ZEROES`: the driver can write zeros without a buffer.
pub(crate) const FEATURE_WRITE_ZEROES: u64 = 1 << 14;

/// The recommended alignment of discarded sectors: a block of 4 KiB. The file systems of the host
/// deallocate only whole blocks.
const DISCARD_ALIGNMENT: u32 = 8;

/// `VIRTIO_BLK_F_MQ`: the device has several queues.
pub(crate) const FEATURE_SEVERAL_QUEUES: u64 = 1 << 12;

/// The configuration registers, up to the last one in use.
#[derive(Clone, Copy, Debug, Immutable, IntoBytes)]
#[repr(C)]
pub(crate) struct BlockConfiguration {
    /// The capacity in sectors.
    capacity: u64,
    /// The maximum size of a buffer. The feature is not offered.
    max_segment_size: u32,
    /// The maximum number of data buffers in a request.
    max_segments: u32,
    /// The geometry, the block size, the topology and the cache mode. Their features are not
    /// offered.
    not_offered: [u8; 18],
    /// The number of queues, or zero if the feature is not offered.
    queue_count: u16,
    /// The maximum number of sectors in a discard request.
    max_discard_sectors: u32,
    /// The maximum number of segments in a discard request.
    max_discard_segments: u32,
    /// The recommended alignment of discarded sectors.
    discard_alignment: u32,
    /// The maximum number of sectors in a write-zeroes request.
    max_zeroed_sectors: u32,
    /// The maximum number of segments in a write-zeroes request.
    max_zeroed_segments: u32,
    /// Whether a write-zeroes request can deallocate sectors.
    zeroing_may_deallocate: u8,
    /// Reserved.
    reserved: [u8; 7],
}

impl BlockConfiguration {
    /// Returns the registers of a disk with this capacity. `queue_count` is zero if the device does
    /// not offer several queues.
    pub(crate) fn new(sector_count: u64, queue_count: u16) -> Self {
        Self {
            capacity: sector_count,
            max_segment_size: 0,
            max_segments: MAX_SEGMENTS,
            not_offered: [0; 18],
            queue_count,
            max_discard_sectors: MAX_CLEARED_SECTORS,
            max_discard_segments: 1,
            discard_alignment: DISCARD_ALIGNMENT,
            max_zeroed_sectors: MAX_CLEARED_SECTORS,
            max_zeroed_segments: 1,
            zeroing_may_deallocate: 1,
            reserved: [0; 7],
        }
    }

    /// Returns the size of the registers that exist with these features of the device.
    pub(crate) fn readable_size(features: u64) -> usize {
        if features & (FEATURE_DISCARD | FEATURE_WRITE_ZEROES) == 0 {
            // A guest from an old snapshot can have a disk with only these registers.
            offset_of!(Self, max_discard_sectors)
        } else {
            size_of::<Self>()
        }
    }
}
