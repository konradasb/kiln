//! Ethernet, IPv4 and UDP headers of packets that Kiln sends to a guest.
//!
//! The DHCP server, the metadata service and the packet filter answer some frames of the guest
//! themselves. They build their responses with this crate. Each of them has its own parser, because
//! they accept different frames.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod ipv4;
mod udp;

pub use ipv4::{Fragmentation, Ipv4Header};
pub use udp::UdpFrame;

/// The size of the Ethernet header.
pub const ETHERNET_SIZE: usize = 14;

/// The size of the IPv4 header without options.
pub const IPV4_SIZE: usize = 20;

/// The size of the UDP header.
pub const UDP_SIZE: usize = 8;

/// `EtherType` values, in the byte order of the network.
pub mod ether_type {
    /// IPv4.
    pub const IPV4: [u8; 2] = [0x08, 0x00];
    /// ARP.
    pub const ARP: [u8; 2] = [0x08, 0x06];
}

/// IP protocol numbers.
pub mod protocol {
    /// ICMP.
    pub const ICMP: u8 = 1;
    /// TCP.
    pub const TCP: u8 = 6;
    /// UDP.
    pub const UDP: u8 = 17;
}

/// Returns the Internet checksum of the concatenated parts, which have at most 64 KiB in total.
/// Only the last part may have an odd size.
///
/// The checksum of data that includes its own checksum is zero.
#[must_use]
pub fn checksum(parts: &[&[u8]]) -> [u8; 2] {
    let words = parts.iter().flat_map(|part| part.chunks(2));
    // The sum cannot overflow, because a packet has at most 64 KiB.
    let sum = words.fold(0_u32, |sum, word| {
        let word = u16::from_be_bytes([word[0], word.get(1).copied().unwrap_or(0)]);
        sum.wrapping_add(word.into())
    });
    let [a, b, c, d] = sum.to_be_bytes();
    let (high, low) = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
    let (folded, carry) = high.overflowing_add(low);
    let folded = folded.wrapping_add(carry.into());
    (!folded).to_be_bytes()
}

#[cfg(test)]
mod tests;
