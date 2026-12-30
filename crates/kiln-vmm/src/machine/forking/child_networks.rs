//! The networks of the children of a fork.
//!
//! The process of a VM cannot create a network, so the client of the fork opens the files. The
//! parent passes them on, but only the child can connect them to vhost-net.

use kiln_host_network::HostNetwork;
use kiln_net::{FrameStream, Tap};
use kiln_spec::{NetworkBackend, NetworkSpec, PublishedPort};
use kiln_vhost::VhostFile;

use super::super::host_files::OpenNetwork;

/// The network of a child's network card.
///
/// The guest keeps the addresses of its parent, so the child requires a separate network. The guest
/// does not detect the change, but its existing connections break, because the new network does not
/// know them.
#[derive(Debug)]
pub enum ChildNetwork {
    /// An automatic network from [`new_host_network`](crate::new_host_network).
    Automatic(HostNetwork),
    /// A tap device with the same MTU as that of the parent.
    ///
    /// The guest keeps its neighbour cache. If the gateway has another MAC address in this network,
    /// the guest needs up to about a minute to detect this.
    Tap {
        /// The name of the tap device.
        name: String,
        /// The tap device.
        tap: Tap,
        /// The files with which the host kernel serves the network card: none, or one for each
        /// queue pair. They must not have an owner yet. The card must have `vhost` in its spec.
        /// Without files, Kiln serves the card of a child.
        vhost: Vec<VhostFile>,
    },
    /// A userspace network from [`start_user_network`](crate::start_user_network). The parent
    /// must have a userspace network too, because a guest cannot give up the offloads of a tap
    /// device while it is running.
    User {
        /// The connection to passt.
        stream: FrameStream,
        /// The published ports. They must differ from those of the parent, which keeps its ports.
        ports: Vec<PublishedPort>,
    },
}

impl ChildNetwork {
    /// Returns the number of queue pairs.
    pub(crate) fn queue_count(&self) -> usize {
        match self {
            Self::Automatic(network) => network.tap.queue_count(),
            Self::Tap { tap, .. } => tap.queue_count(),
            Self::User { .. } => 1,
        }
    }

    /// Returns the number of files for vhost-net.
    pub(crate) fn vhost_file_count(&self) -> usize {
        match self {
            Self::Tap { vhost, .. } => vhost.len(),
            Self::Automatic(_) | Self::User { .. } => 0,
        }
    }

    /// Returns the files, and describes the network in the spec.
    pub(in crate::machine) fn open(self, spec: &mut NetworkSpec) -> OpenNetwork {
        spec.ports.clear();
        // The connection belongs to the parent.
        spec.socket = None;
        // A child cannot use the connections of its parent to vhost-net.
        spec.vhost = self.vhost_file_count() != 0;
        match self {
            Self::Automatic(network) => {
                (spec.backend, spec.tap) = (NetworkBackend::Automatic, None);
                network.into()
            }
            Self::Tap { name, tap, vhost } => {
                (spec.backend, spec.tap) = (NetworkBackend::Tap, Some(name));
                OpenNetwork {
                    vhost_files: vhost,
                    ..tap.into()
                }
            }
            Self::User { stream, ports } => {
                (spec.backend, spec.tap) = (NetworkBackend::User, None);
                spec.ports = ports;
                stream.into()
            }
        }
    }
}

/// Connects the network cards of a child to vhost-net. The connections belong to the calling
/// process, which must therefore be that of the child. If the host refuses a connection, for
/// example because of a limit on the number of threads, Kiln serves the card.
pub(super) fn connect_to_vhost(cards: &mut [NetworkSpec], networks: &mut [OpenNetwork]) {
    for (card, network) in cards.iter_mut().zip(networks) {
        if let Err(error) = network.connect_to_vhost() {
            let id = card.id.as_deref().unwrap_or_default();
            log::warn!("Kiln serves the network card `{id}` itself: {error}");
            card.vhost = false;
        }
    }
}
