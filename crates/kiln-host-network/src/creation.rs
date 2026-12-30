//! Creation of the network of a guest.

mod links;
#[expect(unsafe_code, reason = "one thread enters a new network namespace")]
mod namespace;
mod netlink;
mod packet_rules;

use std::fs::{self, File};
use std::net::Ipv4Addr;
use std::os::fd::AsFd;

use kiln_tap::Tap;
use kiln_units::MacAddress;

use crate::name_servers::host_name_server;
use crate::{FORWARDING, GuestAddresses, HostNetwork, HostNetworkError, failed_to};
use links::Links;
use packet_rules::PacketRules;

/// The first address of 198.18.0.0/15, the range that Kiln uses. It is reserved for benchmarks of
/// network devices, so no real network should use it.
const FIRST_ADDRESS: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 0);

/// The prefix length of this range.
const PREFIX: u8 = 15;

/// The number of address pairs in this range.
const PAIRS: u32 = 1 << 16;

/// The prefix length of a network with two addresses.
const PAIR_PREFIX: u8 = 31;

/// The name pattern for the host end of a veth pair. The kernel replaces `%d` with a number.
const HOST_END: &str = "kiln%d";

/// The name of the other end, in the namespace.
const UPLINK: &str = "uplink";

/// The name of the tap device, in the namespace.
const TAP: &str = "tap0";

/// The MAC address of the gateway, which is the same for all guests. A guest caches it, and can be
/// restored or forked into another network. With a different MAC address there, the frames of the
/// guest would be lost until its ARP entry expires, after about a minute.
const GATEWAY_MAC_ADDRESS: MacAddress = MacAddress::locally_administered(*b"\x02kiln\x01");

/// The network namespace of the current thread.
const OWN_NAMESPACE: &str = "/proc/thread-self/ns/net";

/// Creates the network. The current thread remains in the new namespace.
pub(crate) fn make(
    guest: GuestAddresses,
    queue_count: usize,
) -> Result<HostNetwork, HostNetworkError> {
    let mut host_links =
        Links::open().map_err(failed_to("open a socket for the interfaces of the host"))?;
    let host_rules =
        PacketRules::open().map_err(failed_to("open a socket for the packet rules of the host"))?;
    let host =
        File::open(OWN_NAMESPACE).map_err(failed_to("open the network namespace of the host"))?;
    namespace::enter_new().map_err(failed_to("create a network namespace"))?;

    let mut links = Links::open().map_err(failed_to("open a socket for interfaces"))?;
    let connect = links.connect(UPLINK, host.as_fd(), HOST_END);
    connect.map_err(failed_to("create a veth pair"))?;
    let uplink = links
        .find(UPLINK)
        .map_err(failed_to("find the veth interface"))?;
    let (host_address, own_address) = pair(uplink.peer);
    host_links
        .set_up(uplink.peer, host_address, PAIR_PREFIX)
        .and_then(|()| links.set_up(uplink.index, own_address, PAIR_PREFIX))
        .and_then(|()| links.set_gateway(host_address))
        .map_err(failed_to("configure the veth pair"))?;

    let tap = Tap::create(TAP, queue_count)?;
    links
        .find(TAP)
        .and_then(|link| {
            links.set_mac_address(link.index, GATEWAY_MAC_ADDRESS)?;
            links.set_up(link.index, guest.gateway, guest.prefix)
        })
        .map_err(failed_to("configure the tap device"))?;
    fs::write(FORWARDING, "1").map_err(failed_to("enable packet forwarding"))?;
    let name_server = host_name_server();
    if name_server.is_none() {
        log::warn!(
            "the guest has no name server: the host uses only one on its loopback interface"
        );
    }
    PacketRules::open()
        .and_then(|rules| rules.connect_guest(uplink.index, host_address, guest, name_server))
        .map_err(failed_to("create the packet rules of the namespace"))?;
    let rules = host_rules.let_out(uplink.peer, own_address);
    Ok(HostNetwork {
        tap,
        rules: rules.map_err(failed_to("create the packet rules of the host"))?,
        address: own_address,
    })
}

/// Returns the addresses of the host end and of the other end of a veth pair. They are derived from
/// the index of the host interface, which is unique. Two pairs can have the same addresses only if
/// the host has created 65,535 interfaces between them.
fn pair(host_end: u32) -> (Ipv4Addr, Ipv4Addr) {
    // The first pair of addresses is that of guest and gateway.
    let number = 1 + host_end % (PAIRS - 1);
    let first = FIRST_ADDRESS.to_bits() + 2 * number;
    (Ipv4Addr::from_bits(first), Ipv4Addr::from_bits(first + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_stays_within_the_addresses_of_kiln_and_out_of_the_guests() {
        let number = |address: Ipv4Addr| address.to_bits() - FIRST_ADDRESS.to_bits();
        for index in [0, 1, 2, 65_534, 65_535, 65_536, u32::MAX] {
            let (host, own) = pair(index);
            assert_eq!(number(own), number(host) + 1);
            assert_eq!(number(host) % 2, 0);
            assert_eq!(HostNetwork::host_for(own), host);
            assert!((2..2 * PAIRS).contains(&number(host)), "{index}: {host}");
        }
        assert_eq!(pair(7).1, Ipv4Addr::new(198, 18, 0, 17));
    }
}
