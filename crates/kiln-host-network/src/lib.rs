//! Per-VM host networking: a network namespace, a TAP device and NAT.
//!
//! The tap device of the guest is in a separate network namespace. A veth pair connects the
//! namespace to the host. All namespaces use the same addresses. A guest therefore keeps its
//! address on every host, and clones do not conflict. Addresses are translated twice: in the
//! namespace to an address that is unique on the host, and on the host to the address of the host.
//!
//! ```text
//! guest ── tap ─ namespace ─ uplink ══ kiln0 ─ host ── everything else
//! ```
//!
//! No cleanup is necessary, even if Kiln is killed. The kernel removes the namespace with the tap
//! file descriptor, the veth pair with the namespace, and the packet rules of the host with the
//! socket that created them.
#![cfg(target_os = "linux")]
#![deny(unsafe_code)]

mod links;
mod name_servers;
#[expect(unsafe_code, reason = "one thread enters a new network namespace")]
mod namespace;
mod netlink;
mod packet_rules;

use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;
use std::os::fd::AsFd;
use std::thread;

use kiln_tap::{Tap, TapError};
use kiln_units::MacAddress;
use thiserror::Error;

pub use name_servers::host_name_server;
pub use packet_rules::HostRules;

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

/// The setting for packet forwarding, which each network namespace has separately.
const FORWARDING: &str = "/proc/sys/net/ipv4/ip_forward";

/// The addresses in the network of a guest, which are the same for all guests.
#[derive(Clone, Copy, Debug)]
pub struct GuestAddresses {
    /// The address of the guest.
    pub guest: Ipv4Addr,
    /// The address of the gateway, which is also the name server.
    pub gateway: Ipv4Addr,
    /// The prefix length of both addresses.
    pub prefix: u8,
}

/// Error while creating a network.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum HostNetworkError {
    /// The process lacks a capability.
    #[error("creating a network requires CAP_NET_ADMIN and CAP_SYS_ADMIN")]
    NotAllowed,
    /// A step failed.
    #[error("cannot {step}: {source}")]
    Refused {
        /// The step, as an infinitive phrase.
        step: &'static str,
        /// The cause.
        source: io::Error,
    },
    /// The tap device could not be created.
    #[error(transparent)]
    Tap(#[from] TapError),
}

/// The network of a guest.
#[derive(Debug)]
pub struct HostNetwork {
    /// The tap device of the guest. The network exists until its file descriptor is closed.
    pub tap: Tap,
    /// The rules of the host that forward the packets of the guest.
    pub rules: HostRules,
    /// The address of the guest on the host.
    pub address: Ipv4Addr,
}

impl HostNetwork {
    /// Returns the address of the host end of a veth pair. `guest` is the address of the guest on
    /// the host.
    #[must_use]
    pub fn host_for(guest: Ipv4Addr) -> Ipv4Addr {
        Ipv4Addr::from_bits(guest.to_bits() ^ 1)
    }

    /// Creates a network, and connects it to the network namespace of the current thread. The tap
    /// device has this number of queues.
    ///
    /// # Errors
    ///
    /// Fails if the process lacks a capability, or the host kernel lacks a feature.
    pub fn new(guest: GuestAddresses, queue_count: usize) -> Result<Self, HostNetworkError> {
        if fs::read_to_string(FORWARDING).is_ok_and(|text| text.trim() == "0") {
            log::warn!(
                "the guest can reach only this host, because packet forwarding is disabled: \
                 `sysctl net.ipv4.ip_forward=1` enables it"
            );
        }
        // The thread moves to the new namespace, and exits there.
        let maker = thread::Builder::new()
            .name("network".to_owned())
            .spawn(move || make(guest, queue_count))
            .map_err(failed_to("start a thread"))?;
        maker.join().unwrap_or_else(|_| {
            // The thread does not panic.
            Err(failed_to("run a thread")(ErrorKind::Other.into()))
        })
    }
}

/// Creates the network. The current thread remains in the new namespace.
fn make(guest: GuestAddresses, queue_count: usize) -> Result<HostNetwork, HostNetworkError> {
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

/// Returns a function that converts the error of a step.
fn failed_to(step: &'static str) -> impl Fn(io::Error) -> HostNetworkError {
    move |source| match source.kind() {
        ErrorKind::PermissionDenied => HostNetworkError::NotAllowed,
        _ => HostNetworkError::Refused { step, source },
    }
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
