//! The IPv4 header.

use std::net::Ipv4Addr;

use crate::{IPV4_SIZE, checksum};

/// The fields of an IPv4 header without options.
#[derive(Clone, Copy, Debug)]
pub struct Ipv4Header {
    /// The size of the packet in bytes, including this header.
    pub packet_size: u16,
    /// Whether routers may split the packet.
    pub fragmentation: Fragmentation,
    /// The number of routers that the packet may pass, plus one.
    pub hop_limit: u8,
    /// The [protocol number](crate::protocol) of the content.
    pub protocol: u8,
    /// The address of the sender.
    pub sender: Ipv4Addr,
    /// The address of the receiver.
    pub receiver: Ipv4Addr,
}

/// Whether routers may split a packet into fragments.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fragmentation {
    /// Routers may split the packet.
    Allowed,
    /// Routers drop the packet if it is too large for a link ("don't fragment").
    Forbidden,
}

impl Ipv4Header {
    /// Returns the header with its checksum.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; IPV4_SIZE] {
        let [size_high, size_low] = self.packet_size.to_be_bytes();
        let flags = match self.fragmentation {
            Fragmentation::Allowed => 0,
            Fragmentation::Forbidden => 0x40,
        };
        let mut header = [0; IPV4_SIZE];
        // Version 4, and a header of five 32-bit words.
        header[0] = 0x45;
        header[2] = size_high;
        header[3] = size_low;
        header[6] = flags;
        header[8] = self.hop_limit;
        header[9] = self.protocol;
        header[12..16].copy_from_slice(&self.sender.octets());
        header[16..].copy_from_slice(&self.receiver.octets());
        let sum = checksum(&[&header]);
        header[10..12].copy_from_slice(&sum);
        header
    }
}
