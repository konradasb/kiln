//! The host side of the network cards of children, as far as the user has to choose it.
//!
//! A tap device and a port of the host belong to one VM at a time. The children therefore cannot
//! use those of the parent.

use std::collections::BTreeMap;

use kiln_error_codes::ErrorCode;
use kiln_spec::{NetworkBackend, NetworkSpec, PublishedPort, VmSpec};

use crate::failure::Failure;

/// The host resources of a network card of the parent in its children, with one entry for each
/// child.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ChildNetworks {
    /// The names of tap devices.
    Taps(Vec<String>),
    /// The ports that each child publishes over its userspace network.
    Ports(Vec<Vec<PublishedPort>>),
}

impl ChildNetworks {
    /// Returns the number of children with an entry.
    const fn len(&self) -> usize {
        match self {
            Self::Taps(taps) => taps.len(),
            Self::Ports(ports) => ports.len(),
        }
    }

    /// Returns the tap device of a child.
    pub(super) fn tap(&self, child: usize) -> Option<&str> {
        match self {
            Self::Taps(taps) => taps.get(child).map(String::as_str),
            Self::Ports(_) => None,
        }
    }

    /// Returns the published ports of a child.
    pub(super) fn ports(&self, child: usize) -> &[PublishedPort] {
        match self {
            Self::Taps(_) => &[],
            Self::Ports(ports) => ports.get(child).map_or(&[], Vec::as_slice),
        }
    }
}

/// Checks the given networks for `count` children. Each network card with a tap device needs a
/// device for each child. A userspace network can publish ports for each child.
pub(super) fn check_networks(
    given: &BTreeMap<String, ChildNetworks>,
    parent: &VmSpec,
    count: usize,
) -> Result<(), Failure> {
    for card in &parent.networks {
        let id = card.id.as_deref().unwrap_or_default();
        check_card(id, card, given.get(id), count)?;
    }
    let is_known = |id: &String| {
        let mut cards = parent.networks.iter();
        cards.any(|card| card.id.as_ref() == Some(id))
    };
    match given.keys().find(|id| !is_known(id)) {
        Some(id) => Err(wrong(format!("the VM has no network card `{id}`"), None)),
        None => Ok(()),
    }
}

/// Checks the given networks for one network card of the parent.
fn check_card(
    id: &str,
    card: &NetworkSpec,
    given: Option<&ChildNetworks>,
    count: usize,
) -> Result<(), Failure> {
    let given_count = given.map_or(0, ChildNetworks::len);
    let needs_tap = card.tap.is_some();
    match given {
        None | Some(ChildNetworks::Taps(_)) if needs_tap && given_count != count => {
            let detail = format!(
                "each child needs its own tap device for the network card {id}: {given_count} \
                 given for {count} children"
            );
            let fix = format!("specify {count} with `--net {id}=TAP,TAP`: one for each child");
            Err(wrong(detail, Some(fix)))
        }
        Some(ChildNetworks::Taps(_)) if !needs_tap => Err(wrong(
            format!("the network card {id} is not connected to a tap device"),
            None,
        )),
        Some(ChildNetworks::Ports(_)) if card.backend != NetworkBackend::User => Err(wrong(
            format!("the network card {id} has no userspace network, which could publish ports"),
            None,
        )),
        Some(ChildNetworks::Ports(_)) if given_count != count => {
            let detail = format!(
                "each child needs its own published ports for the network card {id}: \
                 {given_count} entries given for {count} children"
            );
            let fix = format!(
                "specify {count} with `--net {id}=ports=8081:80,8082:80`: one for each child"
            );
            Err(wrong(detail, Some(fix)))
        }
        None | Some(_) => Ok(()),
    }
}

/// Returns the failure for an invalid choice.
const fn wrong(detail: String, fix: Option<String>) -> Failure {
    Failure {
        code: ErrorCode::InvalidValue,
        detail,
        fix,
    }
}

#[cfg(test)]
mod tests {
    use std::slice;

    use serde_json::json;

    use super::*;

    /// Checks the networks for two children of a VM with a tap device, an automatic network and a
    /// userspace network.
    fn check(given: &[(&str, ChildNetworks)]) -> Result<(), Failure> {
        let document = json!({
            "networks": [{ "tap": "tap0" }, { "backend": "automatic" }, { "backend": "user" }],
        });
        let mut spec: VmSpec = serde_json::from_value(document).unwrap();
        spec.name_devices();
        let given = given
            .iter()
            .map(|(id, networks)| ((*id).to_owned(), networks.clone()));
        check_networks(&given.collect(), &spec, 2)
    }

    /// Returns tap devices with these names.
    fn taps(names: &[&str]) -> ChildNetworks {
        ChildNetworks::Taps(names.iter().map(|name| (*name).to_owned()).collect())
    }

    /// Returns one published port for each child.
    fn ports(ports: &[&str]) -> ChildNetworks {
        let ports = ports.iter().map(|port| vec![port.parse().unwrap()]);
        ChildNetworks::Ports(ports.collect())
    }

    #[test]
    fn every_child_requires_a_separate_tap_device() {
        let both = ("net0", taps(&["tap1", "tap2"]));
        check(slice::from_ref(&both)).unwrap();
        for wrong in [
            &[][..],
            &[("net0", taps(&["tap1"]))],
            &[("net0", ports(&["8081:80", "8082:80"]))],
            &[both.clone(), ("net1", taps(&["tap3", "tap4"]))],
            &[both.clone(), ("net3", taps(&["tap3", "tap4"]))],
        ] {
            let failure = check(wrong).unwrap_err();
            assert_eq!(failure.code, ErrorCode::InvalidValue, "{failure}");
        }
    }

    #[test]
    fn a_child_can_publish_ports_over_a_userspace_network() {
        let both = ("net0", taps(&["tap1", "tap2"]));
        let published = ports(&["8081:80", "8082:80"]);
        check(&[both.clone(), ("net2", published.clone())]).unwrap();
        for wrong in [
            ("net1", published),
            ("net2", ports(&["8081:80"])),
            ("net2", taps(&["tap3", "tap4"])),
        ] {
            let failure = check(&[both.clone(), wrong]).unwrap_err();
            assert_eq!(failure.code, ErrorCode::InvalidValue, "{failure}");
        }
    }
}
