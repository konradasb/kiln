//! Memory layout of descriptors and used-ring elements. All integers are little-endian, like every
//! processor that Kiln supports.

use kiln_units::ByteSize;
use zerocopy::{FromBytes, Immutable, IntoBytes};

/// Size of a [`Descriptor`] in bytes.
pub(crate) const DESCRIPTOR_SIZE: u64 = ByteSize::from_usize(size_of::<Descriptor>()).as_u64();

/// An entry of a descriptor table, which describes one buffer.
#[derive(Clone, Copy, Debug, Default, FromBytes, Immutable, IntoBytes)]
#[repr(C)]
pub struct Descriptor {
    /// Guest physical address of the buffer.
    pub address: u64,
    /// Length of the buffer in bytes.
    pub length: u32,
    /// Combination of the flags below.
    pub flags: u16,
    /// Index of the next descriptor, if [`Self::HAS_NEXT`] is set.
    pub next: u16,
}

impl Descriptor {
    /// The chain continues at `next`.
    pub const HAS_NEXT: u16 = 1 << 0;
    /// The buffer is device-writable. Without this flag, it is device-readable.
    pub const IS_WRITABLE: u16 = 1 << 1;
    /// The buffer contains an indirect descriptor table.
    pub const IS_TABLE: u16 = 1 << 2;

    /// Returns whether `flag` is set.
    pub(crate) fn has(&self, flag: u16) -> bool {
        self.flags & flag != 0
    }
}

/// An entry of the used ring, which returns a chain to the guest.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes)]
#[repr(C)]
pub(crate) struct UsedElement {
    /// Index of the first descriptor of the chain.
    pub(crate) head: u32,
    /// Number of bytes that the device wrote.
    pub(crate) written: u32,
}
