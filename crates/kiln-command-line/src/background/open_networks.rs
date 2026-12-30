//! Networks for the network cards of VM processes that exist already. A confined process cannot
//! open or create a network itself.

use std::collections::BTreeSet;
use std::os::fd::OwnedFd;
use std::path::Path;

use kiln_api::NewNetwork;
use kiln_spec::{NetworkSpec, PublishedPort, descriptor_in};
use kiln_vmm::{
    FrameStream, MachineError, Tap, UserNetworkError, connect_to_passt, new_host_network,
    start_user_network, use_connection,
};

use crate::failure::Failure;
use crate::inherited_files::duplicates;

/// Opens a tap device with this number of queue pairs. `id` is the ID of the network card.
pub(super) fn open_tap(id: &str, name: &str, queues: u32) -> Result<NewNetwork<OwnedFd>, Failure> {
    let queue_count = usize::try_from(queues).unwrap_or(usize::MAX);
    let tap = match passed_file(Path::new(name))? {
        Some(file) => Tap::from_passed(file),
        None => Tap::open(name, queue_count),
    };
    let tap = tap.map_err(|source| MachineError::Network {
        id: id.to_owned(),
        source,
    })?;
    let mtu = tap.mtu();
    let (device, other_queues) = tap.into_files();
    Ok(NewNetwork {
        mtu,
        device,
        other_queues,
        tap: Some(name.to_owned()),
        rules: None,
        address: None,
        ports: Vec::new(),
        vhost: Vec::new(),
    })
}

/// Creates a network of the backend `automatic` for a network card.
pub(crate) fn create_network(id: &str, card: &NetworkSpec) -> Result<NewNetwork<OwnedFd>, Failure> {
    let network = new_host_network(card).map_err(|source| MachineError::HostNetwork {
        id: id.to_owned(),
        source,
    })?;
    let mtu = network.tap.mtu();
    let (device, other_queues) = network.tap.into_files();
    Ok(NewNetwork {
        mtu,
        device,
        other_queues,
        tap: None,
        rules: Some(network.rules.into()),
        address: Some(network.address),
        ports: Vec::new(),
        vhost: Vec::new(),
    })
}

/// Connects to the userspace network of a network card. Starts a network stack if the card
/// has no socket.
pub(super) fn open_user_network(
    id: &str,
    card: &NetworkSpec,
) -> Result<NewNetwork<OwnedFd>, Failure> {
    let stream = match &card.socket {
        None => start_user_network(&card.ports),
        Some(socket) => match passed_file(socket)? {
            Some(connection) => use_connection(connection),
            None => connect_to_passt(socket),
        },
    };
    user_network(id, stream, &card.ports)
}

/// Returns the resources of a network card with this userspace network, which publishes these
/// ports.
pub(crate) fn user_network(
    id: &str,
    stream: Result<FrameStream, UserNetworkError>,
    ports: &[PublishedPort],
) -> Result<NewNetwork<OwnedFd>, Failure> {
    let stream = stream.map_err(|source| MachineError::UserNetwork {
        id: id.to_owned(),
        source,
    })?;
    Ok(NewNetwork {
        device: stream.into(),
        other_queues: Vec::new(),
        mtu: FrameStream::MTU,
        tap: None,
        rules: None,
        address: None,
        ports: ports.to_vec(),
        vhost: Vec::new(),
    })
}

/// Returns a duplicate of the inherited file that a path refers to, or `None` for an ordinary path.
fn passed_file(path: &Path) -> Result<Option<OwnedFd>, Failure> {
    let Some(number) = descriptor_in(path) else {
        return Ok(None);
    };
    let files = duplicates(&BTreeSet::from([number]))?;
    Ok(files.into_iter().next().map(|(_, file)| file))
}
