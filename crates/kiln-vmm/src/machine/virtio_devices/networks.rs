//! The network cards.

use std::sync::Arc;

use kiln_event_loop::Worker;
use kiln_net::{DhcpScope, Link, MacAddress, Network, NetworkLimits, NetworkSettings};
use kiln_packet_filter::{Destination, PacketFilter, Surroundings};
use kiln_random::random_bytes;
use kiln_spec::{NetworkSpec, VhostUserType, VmSpec};

use super::{DeviceAssembly, DeviceSubject};
use crate::machine::MachineError;
use crate::machine::host_files::OpenNetwork;

impl DeviceAssembly<'_> {
    /// Adds a network card with its open network. A missing MAC address is generated and added to
    /// the spec.
    pub(in crate::machine) fn add_network(
        &mut self,
        spec: &mut NetworkSpec,
        network: OpenNetwork,
    ) -> Result<(), MachineError> {
        let id = spec.id.clone().unwrap_or_default();
        self.done
            .host_rules
            .extend(network.rules.map(|rules| (id.clone(), rules)));
        self.done
            .addresses
            .extend(network.address.map(|address| (id.clone(), address)));
        let limits = self.done.io_devices.limiters.of_network(spec);
        let pairs = 0..network.link.queue_count();
        let pairs = pairs
            .map(|_| self.done.workers.next())
            .collect::<Result<_, _>>()?;
        let mut card = network_card(spec, network.link, limits, pairs)?;
        // The rules can change later, so there is always a filter, even without any rules.
        if let Some(surroundings) = network.surroundings {
            card = card.with_filter(filter_for(spec, surroundings));
        }
        if !network.vhost.is_empty() {
            let result = card.with_vhost(network.vhost);
            card = result.map_err(MachineError::exhausted(
                "to create an event file descriptor",
            ))?;
        }
        if let Some(lease) = network.lease {
            // The network stack of the user can assign other addresses. It answers DHCP requests
            // itself, unless the network policy drops them.
            let scope = match spec.socket {
                Some(_) => DhcpScope::Filtered,
                None => DhcpScope::Always,
            };
            card = card.with_lease(lease, scope);
        }
        if let Some(metadata) = &self.metadata {
            card = card.with_metadata(Arc::clone(metadata));
        }
        let card = self.add(card, DeviceSubject::Network { id });
        self.done.io_devices.networks.push(card);
        Ok(())
    }
}

/// Generates the missing MAC addresses in a spec.
///
/// # Errors
///
/// Fails if the host cannot provide random numbers.
pub(in crate::machine) fn generate_mac_addresses(spec: &mut VmSpec) -> Result<(), MachineError> {
    let cards = spec.networks.iter_mut().map(|card| &mut card.mac);
    let network_devices = spec.vhost_user.iter_mut();
    let network_devices = network_devices.filter(|device| device.kind == VhostUserType::Network);
    for address in cards.chain(network_devices.map(|device| &mut device.mac)) {
        if address.is_none() {
            *address = Some(random_address()?);
        }
    }
    Ok(())
}

/// Creates a network card. The guest receives the MTU of the link, so that both sides match.
fn network_card(
    spec: &mut NetworkSpec,
    link: Link,
    limits: NetworkLimits,
    workers: Vec<Arc<Worker>>,
) -> Result<Network, MachineError> {
    let mac_address = match spec.mac {
        Some(address) => address,
        None => random_address()?,
    };
    spec.mac = Some(mac_address);
    if let Link::Stream(stream) = &link {
        // If the network stack has exited, the guest has no network, as with any later exit.
        if let Err(error) = stream.announce(mac_address, NetworkSpec::GUEST_ADDRESS) {
            log::warn!("cannot send the address of the guest to the network stack: {error}");
        }
    }
    let settings = NetworkSettings {
        mac_address,
        mtu: Some(link.mtu()),
    };
    Ok(Network::new(workers, link, settings, limits))
}

/// Creates the packet filter for a network that Kiln manages.
fn filter_for(spec: &NetworkSpec, surroundings: Surroundings) -> PacketFilter {
    let reach = spec.reach.clone();
    PacketFilter::new(
        surroundings,
        reach.unwrap_or_else(|| vec![Destination::Everything]),
    )
}

/// Returns a random MAC address, which is very likely unique.
pub(super) fn random_address() -> Result<MacAddress, MachineError> {
    let random = random_bytes().map_err(MachineError::exhausted("to provide random numbers"))?;
    Ok(MacAddress::locally_administered(random))
}
