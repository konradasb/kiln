//! The host side of the network cards.

use std::collections::BTreeMap;
use std::path::Path;

use kiln_host_network::{GuestAddresses, HostNetwork, HostNetworkError};
use kiln_net::{FrameStream, Tap, TapError};
use kiln_spec::{NetworkBackend, NetworkSpec};
use kiln_user_network::{UserNetworkError, connect_to_passt, start_user_network, use_connection};
use kiln_vhost::VhostNet;

use crate::machine::MachineError;
use crate::machine::host_files::OpenNetwork;
use crate::machine::passed_files::PassedFiles;

/// Opens or creates the network for a network card. `existing` contains the automatic networks that
/// the caller has created, by the ID of their card.
pub(in crate::machine) fn open_network(
    spec: &NetworkSpec,
    passed: &PassedFiles,
    existing: &mut BTreeMap<String, HostNetwork>,
) -> Result<OpenNetwork, MachineError> {
    Ok(match spec.backend {
        NetworkBackend::Tap => {
            let tap = existing_tap(spec, passed)?;
            OpenNetwork {
                vhost: connect_to_vhost(spec, &tap)?,
                ..tap.into()
            }
        }
        NetworkBackend::Automatic => {
            let id = spec.id.as_deref().unwrap_or_default();
            let network = existing
                .remove(id)
                .map_or_else(|| automatic_network(spec), Ok)?;
            network.into()
        }
        NetworkBackend::User => {
            let stream = userspace_network(spec, passed);
            let stream = stream.map_err(|source| MachineError::UserNetwork {
                id: spec.id.clone().unwrap_or_default(),
                source,
            })?;
            let network: OpenNetwork = stream.into();
            OpenNetwork {
                // The network stack of the user can assign other addresses. It answers DHCP
                // requests itself, unless the network policy drops them.
                lease: network
                    .lease
                    .filter(|_| spec.socket.is_none() || spec.has_rules()),
                ..network
            }
        }
    })
}

/// Connects to the userspace network of a network card. Starts a network stack if the card
/// has no socket.
fn userspace_network(
    spec: &NetworkSpec,
    passed: &PassedFiles,
) -> Result<FrameStream, UserNetworkError> {
    let Some(socket) = &spec.socket else {
        return start_user_network(&spec.ports);
    };
    let connection = passed.duplicate(socket);
    let connection = connection.map_err(|source| UserNetworkError::NotConnected {
        socket: socket.clone(),
        source,
    })?;
    connection.map_or_else(|| connect_to_passt(socket), use_connection)
}

/// Opens the tap device for a network card.
fn existing_tap(spec: &NetworkSpec, passed: &PassedFiles) -> Result<Tap, MachineError> {
    // A valid spec contains the tap device.
    let name = spec.tap.as_deref().unwrap_or_default();
    let file = passed.duplicate(Path::new(name)).map_err(TapError::NotATap);
    let tap = file.and_then(|file| match file {
        Some(file) => Tap::from_passed(file),
        None => Tap::open(name, queue_count(spec)),
    });
    tap.map_err(|source| MachineError::Network {
        id: spec.id.clone().unwrap_or_default(),
        source,
    })
}

/// Opens a connection to vhost-net for each queue pair, if the host kernel is to serve the card.
fn connect_to_vhost(spec: &NetworkSpec, tap: &Tap) -> Result<Vec<VhostNet>, MachineError> {
    if !spec.vhost {
        return Ok(Vec::new());
    }
    let pairs = 0..tap.queue_count();
    let connections = pairs.map(|_| VhostNet::open()).collect::<Result<_, _>>();
    connections.map_err(|source| MachineError::Vhost {
        id: spec.id.clone().unwrap_or_default(),
        source,
    })
}

/// Returns the number of queue pairs of a network card.
fn queue_count(spec: &NetworkSpec) -> usize {
    usize::try_from(spec.queues).unwrap_or(usize::MAX)
}

/// Creates an automatic network for a network card of the child of a fork. The confined process of
/// the child cannot create one itself. `parent` is the card of the parent.
///
/// # Errors
///
/// Fails if this process lacks the required capabilities, or if the host lacks a required feature.
pub fn new_host_network(parent: &NetworkSpec) -> Result<HostNetwork, HostNetworkError> {
    let addresses = GuestAddresses {
        guest: NetworkSpec::GUEST_ADDRESS,
        gateway: NetworkSpec::GATEWAY,
        prefix: NetworkSpec::PREFIX,
    };
    HostNetwork::new(addresses, queue_count(parent))
}

/// Creates the automatic network for a network card.
fn automatic_network(spec: &NetworkSpec) -> Result<HostNetwork, MachineError> {
    let id = spec.id.clone().unwrap_or_default();
    let network = new_host_network(spec).map_err(|source| MachineError::HostNetwork {
        id: id.clone(),
        source,
    })?;
    log::info!(
        "the address of the guest on the network card `{id}` is {}",
        network.address
    );
    Ok(network)
}
