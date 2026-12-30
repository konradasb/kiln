//! Guest physical addresses.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ByteSize;

/// A guest physical address.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(transparent)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct GuestAddress(u64);

impl GuestAddress {
    /// Creates an address from an integer.
    #[must_use]
    pub const fn new(address: u64) -> Self {
        Self(address)
    }

    /// Returns the address as an integer.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Returns the address `size` bytes after this one, or `None` on overflow.
    #[must_use]
    pub const fn checked_add(self, size: ByteSize) -> Option<Self> {
        match self.0.checked_add(size.as_u64()) {
            Some(address) => Some(Self(address)),
            None => None,
        }
    }

    /// Returns the offset of this address from `start`, or `None` if this address is lower.
    #[must_use]
    pub const fn checked_offset_from(self, start: Self) -> Option<ByteSize> {
        match self.0.checked_sub(start.0) {
            Some(offset) => Some(ByteSize::from_bytes(offset)),
            None => None,
        }
    }

    /// Returns whether the address is a multiple of `alignment`. With an alignment of zero, this is
    /// true only for address zero.
    #[must_use]
    pub const fn is_aligned_to(self, alignment: ByteSize) -> bool {
        self.0.is_multiple_of(alignment.as_u64())
    }
}

impl fmt::Display for GuestAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:#x}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_does_not_wrap() {
        let last = GuestAddress::new(u64::MAX);
        assert_eq!(last.checked_add(ByteSize::from_bytes(1)), None);
        assert_eq!(GuestAddress::new(1).checked_offset_from(last), None);
        assert_eq!(
            GuestAddress::new(0x3000).checked_offset_from(GuestAddress::new(0x1000)),
            Some(ByteSize::from_kib(8))
        );
    }

    #[test]
    fn only_address_zero_is_aligned_to_zero() {
        let page = ByteSize::from_kib(4);
        for (address, is_aligned) in [(0, true), (0xfff, false), (0x1000, true), (0x1001, false)] {
            let address = GuestAddress::new(address);
            assert_eq!(address.is_aligned_to(page), is_aligned, "{address}");
            let is_zero = address == GuestAddress::new(0);
            assert_eq!(address.is_aligned_to(ByteSize::ZERO), is_zero, "{address}");
        }
    }

    #[test]
    fn addresses_are_shown_in_hexadecimal() {
        assert_eq!(GuestAddress::new(0x10_0000).to_string(), "0x100000");
    }
}
