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
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![deny(unsafe_code)]

#[cfg(any(target_os = "linux", test))]
mod address_pairs;
#[cfg_attr(not(target_os = "linux"), path = "creation/absent.rs")]
mod creation;
#[cfg(any(target_os = "linux", test))]
mod flow_limit;
mod host_rules;
mod name_servers;

use std::fs;
use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;
use std::thread;

use kiln_tap::{Tap, TapError};
use thiserror::Error;

pub use host_rules::HostRules;
pub use name_servers::host_name_server;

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
            .spawn(move || creation::make(guest, queue_count))
            .map_err(failed_to("start a thread"))?;
        maker.join().unwrap_or_else(|_| {
            // The thread does not panic.
            Err(failed_to("run a thread")(ErrorKind::Other.into()))
        })
    }
}

/// Returns a function that converts the error of a step.
fn failed_to(step: &'static str) -> impl Fn(io::Error) -> HostNetworkError {
    move |source| match source.kind() {
        ErrorKind::PermissionDenied => HostNetworkError::NotAllowed,
        _ => HostNetworkError::Refused { step, source },
    }
}
