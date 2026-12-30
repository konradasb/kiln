//! The socket and the confinement of the exporter on Linux.

use std::io;

use kiln_confinement::{Confinement, ThreadKind};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use rustix::thread::{
    CapabilitySet, CapabilitySets, set_capabilities, set_name as set_thread_name,
};

use super::Side;
use crate::endpoint::Endpoint;

/// Returns the sides of the senders and of the exporter.
pub(super) fn connect() -> io::Result<(Side, Side)> {
    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    let kind = SocketType::SEQPACKET;
    let (sender, receiver) = socketpair(AddressFamily::UNIX, kind, flags, None)?;
    let side = |socket| Side {
        socket,
        presence: None,
    };
    Ok((side(sender), side(receiver)))
}

/// Sets the name of this process, which is only for tools such as `ps`.
pub(super) fn set_name() {
    let _ = set_thread_name(c"kiln-trace");
}

/// Limits this process to connections with the collector.
pub(super) fn confine(endpoint: &Endpoint) -> io::Result<()> {
    set_capabilities(
        None,
        CapabilitySets {
            effective: CapabilitySet::empty(),
            permitted: CapabilitySet::empty(),
            inheritable: CapabilitySet::empty(),
        },
    )?;
    let mut confinement = Confinement::new(ThreadKind::TraceExporter)?;
    if let Endpoint::Http { port, .. } = endpoint {
        confinement = confinement.allow_connections(*port)?;
    }
    Ok(confinement.apply()?)
}
