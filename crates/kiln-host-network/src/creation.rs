//! Creation of the network of a guest.

mod links;
#[expect(unsafe_code, reason = "one thread enters a new network namespace")]
mod namespace;
mod netlink;
mod packet_rules;

use std::fs::{self, File};
use std::os::fd::AsFd;

use kiln_random::random_bytes;
use kiln_tap::Tap;
use kiln_units::MacAddress;

use crate::address_pairs::{self, AddressPair};
use crate::flow_limit::{TABLE_SIZE, flow_limit};
use crate::name_servers::host_name_server;
use crate::{FORWARDING, GuestAddresses, HostNetwork, HostNetworkError, failed_to};
use links::{Link, Links, NewLink};
use packet_rules::PacketRules;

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

/// The MAC address of the other end of a veth pair. Only the host end can see it, so it can be the
/// same for all VMs.
const UPLINK_MAC_ADDRESS: MacAddress = MacAddress::locally_administered(*b"\x02kiln\x02");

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
    let (uplink, pair) = connect_to_host(&mut links, &host, &mut host_links)?;
    let tap = Tap::create(TAP, queue_count)?;
    let tap_link = links
        .find(TAP)
        .and_then(|link| {
            links.set_mac_address(link.index, GATEWAY_MAC_ADDRESS)?;
            links.set_up(link.index, guest.gateway, guest.prefix)?;
            Ok(link)
        })
        .map_err(failed_to("configure the tap device"))?;
    fs::write(FORWARDING, "1").map_err(failed_to("enable packet forwarding"))?;
    create_rules(guest, pair, uplink, tap_link)?;
    let rules = host_rules
        .let_out(uplink.peer, pair.own)
        .map_err(PacketRules::explain);
    Ok(HostNetwork {
        tap,
        rules: rules.map_err(failed_to("create the packet rules of the host"))?,
        address: pair.own,
    })
}

/// Connects the namespace to the host with a veth pair. Returns the end in the namespace, and the
/// addresses of both ends.
fn connect_to_host(
    links: &mut Links,
    host: &File,
    host_links: &mut Links,
) -> Result<(Link, AddressPair), HostNetworkError> {
    // Programs on the host can identify interfaces by their MAC address.
    let host_mac_address = random_bytes()
        .map(MacAddress::locally_administered)
        .map_err(failed_to("generate a MAC address"))?;
    let own_end = NewLink {
        name: UPLINK,
        mac_address: UPLINK_MAC_ADDRESS,
    };
    let host_end = NewLink {
        name: HOST_END,
        mac_address: host_mac_address,
    };
    links
        .connect(own_end, host.as_fd(), host_end)
        .map_err(failed_to("create a veth pair"))?;
    let uplink = links
        .find(UPLINK)
        .map_err(failed_to("find the veth interface"))?;
    let pair = assign_addresses(host_links, links, uplink)?;
    host_links
        .add_neighbor(uplink.peer, pair.own, UPLINK_MAC_ADDRESS)
        .and_then(|()| links.add_neighbor(uplink.index, pair.host, host_mac_address))
        .map_err(failed_to("add the ends of the veth pair to the ARP table"))?;
    Ok((uplink, pair))
}

/// Creates the packet rules in the namespace.
fn create_rules(
    guest: GuestAddresses,
    pair: AddressPair,
    uplink: Link,
    tap: Link,
) -> Result<(), HostNetworkError> {
    let name_server = host_name_server();
    if name_server.is_none() {
        log::warn!(
            "the guest has no name server: the host has no IPv4 name server outside its loopback \
             interface"
        );
    }
    PacketRules::open()
        .and_then(|mut rules| {
            rules.connect_guest(uplink.index, pair, guest, name_server)?;
            // The setting exists since the first rules have activated the connection tracking.
            let table_size = fs::read_to_string(TABLE_SIZE).ok();
            let limit = flow_limit(table_size.as_deref());
            rules.limit_flows(tap.index, uplink.index, limit)
        })
        .map_err(failed_to("create the packet rules of the namespace"))
}

/// Assigns unused addresses to a veth pair. Returns those of the host end and of the other end.
fn assign_addresses(
    host_links: &mut Links,
    links: &mut Links,
    uplink: Link,
) -> Result<AddressPair, HostNetworkError> {
    let pair = host_links
        .enable(uplink.peer)
        .and_then(|()| {
            address_pairs::reserve_unused(uplink.peer, |pair| {
                host_links.reserve(uplink.peer, pair.host, PAIR_PREFIX)
            })
        })
        .map_err(failed_to("reserve addresses for the veth pair"))?;
    host_links
        .assign_reserved(uplink.peer, pair.host, PAIR_PREFIX)
        .and_then(|()| links.set_up(uplink.index, pair.own, PAIR_PREFIX))
        .and_then(|()| links.set_gateway(pair.host))
        .map_err(failed_to("configure the veth pair"))?;
    Ok(pair)
}
