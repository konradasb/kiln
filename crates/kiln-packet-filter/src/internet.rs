//! Classification of public IPv4 addresses.

use std::net::Ipv4Addr;

/// The networks that are not part of the public internet, with their prefix lengths. They comprise
/// the registry of special-purpose addresses (RFC 6890 and later), multicast addresses, reserved
/// addresses, and the address of a cloud with special access to its VMs.
const OTHERS: [(Ipv4Addr, u8); 16] = [
    // This network.
    (Ipv4Addr::UNSPECIFIED, 8),
    // Private.
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    // Carrier-grade NAT, also used by Tailscale and some clouds.
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    // Loopback.
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    // Link-local, including the metadata services of clouds, which often return credentials.
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    // The agent endpoint of an Azure host, which returns the configuration of the VM.
    (Ipv4Addr::new(168, 63, 129, 16), 32),
    // Private.
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    // IETF protocol assignments.
    (Ipv4Addr::new(192, 0, 0, 0), 24),
    // Documentation.
    (Ipv4Addr::new(192, 0, 2, 0), 24),
    // Deprecated 6to4 relays.
    (Ipv4Addr::new(192, 88, 99, 0), 24),
    // Private.
    (Ipv4Addr::new(192, 168, 0, 0), 16),
    // Benchmark networks, which Kiln uses for the host and all VMs.
    (Ipv4Addr::new(198, 18, 0, 0), 15),
    // Documentation.
    (Ipv4Addr::new(198, 51, 100, 0), 24),
    (Ipv4Addr::new(203, 0, 113, 0), 24),
    // Multicast.
    (Ipv4Addr::new(224, 0, 0, 0), 4),
    // Reserved, including the broadcast address.
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];

/// Returns whether an address is public.
pub(crate) fn has(address: Ipv4Addr) -> bool {
    let is_within = |(network, prefix): &(Ipv4Addr, u8)| is_in(address, *network, *prefix);
    !OTHERS.iter().any(is_within)
}

/// Returns whether an address is in a network with this prefix length.
pub(crate) fn is_in(address: Ipv4Addr, network: Ipv4Addr, prefix: u8) -> bool {
    address.to_bits() & mask(prefix) == network.to_bits()
}

/// Returns the network mask for a prefix length.
pub(crate) fn mask(prefix: u8) -> u32 {
    let others = u32::BITS.saturating_sub(prefix.into());
    // A shift by 32 bits, for a prefix length of 0, returns `None`.
    u32::MAX.checked_shl(others).unwrap_or(0)
}
