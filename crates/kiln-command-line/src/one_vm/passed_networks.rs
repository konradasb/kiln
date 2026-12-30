//! Networks that a client has created for a new or a restored VM.
//!
//! Kiln needs privileges to create an automatic network. A jailed process has none, so its client
//! runs `kiln network create` outside the jail and passes the open files.

use std::collections::BTreeMap;
use std::path::Path;

use kiln_api::{NewNetwork, PassedFile, Problem};
use kiln_spec::{NetworkBackend, NetworkSpec, VmSpec, pointer_step};
use kiln_vmm::{ChildNetwork, HostNetwork, PassedFiles};

use super::forking::network;

/// Returns the networks for the cards of a VM, by the ID of the card. The devices in the spec have
/// IDs, and `files` contains the open files that `networks` refers to.
pub(super) fn passed_networks(
    networks: BTreeMap<String, NewNetwork>,
    spec: &VmSpec,
    files: &PassedFiles,
) -> Result<BTreeMap<String, HostNetwork>, Box<Problem>> {
    let networks = networks.into_iter().map(|(id, new)| {
        let network = passed_network(new, &id, spec, files);
        // The client can send any ID.
        let pointer = || format!("/networks/{}", pointer_step(&id));
        let network = network.map_err(|detail| Problem::invalid_value(pointer(), detail))?;
        Ok((id, network))
    });
    networks.collect()
}

/// Returns the network for the card with this ID, or a description of the problem.
fn passed_network(
    new: NewNetwork,
    id: &str,
    spec: &VmSpec,
    files: &PassedFiles,
) -> Result<HostNetwork, String> {
    let mut cards = spec.networks.iter();
    let card: &NetworkSpec = cards
        .find(|card| card.id.as_deref() == Some(id))
        .ok_or_else(|| format!("the VM does not have a network card with the ID `{id}`"))?;
    if card.backend != NetworkBackend::Automatic {
        return Err(
            "the backend of the network card is not `automatic`; pass a tap device as the `tap` of \
             the card, and a connection to passt as its `socket`"
                .to_owned(),
        );
    }
    let duplicate = |PassedFile { fd }| {
        let file = files.duplicate(Path::new(&format!("/dev/fd/{fd}")));
        let file = file.map_err(|error| error.to_string())?;
        file.ok_or_else(|| format!("{fd} is not the number of a file descriptor"))
    };
    let ChildNetwork::Automatic(network) = network(new.with_files(duplicate)?, card.backend)?
    else {
        return Err("both `rules` and `address` are required".to_owned());
    };
    let queues = network.tap.queue_count();
    if usize::try_from(card.queues) != Ok(queues) {
        return Err(format!(
            "the network has {queues} queue pairs, and the network card has {}",
            card.queues
        ));
    }
    Ok(network)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_contains_the_position_of_an_unknown_card() {
        let new = serde_json::from_str(r#"{ "device": { "fd": 0 }, "mtu": 1500 }"#).unwrap();
        let networks = [("a/b~c".to_owned(), new)].into();
        let result = passed_networks(networks, &VmSpec::default(), &PassedFiles::default());
        let problem = result.unwrap_err();
        assert_eq!(problem.pointer.as_deref(), Some("/networks/a~1b~0c"));
    }
}
