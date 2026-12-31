//! The DHCP service of a network card, which answers instead of a server on the link.

use kiln_dhcp::Lease;

/// When a network card answers the DHCP requests of its guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DhcpScope {
    /// Always.
    Always,
    /// Only while the egress filter has rules, which drop the requests. Otherwise, a server on the
    /// link answers them. The rules can change while the guest runs.
    Filtered,
}

/// A configuration for the guest, and when the card offers it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OfferedLease {
    /// The configuration.
    pub(crate) lease: Lease,
    /// When the card offers it.
    pub(crate) scope: DhcpScope,
}

impl OfferedLease {
    /// Returns the configuration if the card offers it at the moment. `has_rules` tells whether the
    /// egress filter has rules.
    pub(crate) fn current(self, has_rules: bool) -> Option<Lease> {
        (has_rules || self.scope == DhcpScope::Always).then_some(self.lease)
    }
}
