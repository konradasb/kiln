//! The expressions of nftables rules.
//!
//! The kernel evaluates the expressions of a rule in order. They load fields of a packet or of its
//! connection into registers and compare them. If all comparisons succeed, the last expression
//! decides what happens to the packet.

use std::net::Ipv4Addr;

use super::super::netlink::Attributes;
use super::{IPV4, numbers};
use crate::address_pairs::{FIRST_ADDRESS, PREFIX};

/// The attributes of the expressions of a rule.
mod step {
    /// An entry of a list: `NFTA_LIST_ELEM`.
    pub(super) const ENTRY: u16 = 1;
    /// The name of an expression.
    pub(super) const NAME: u16 = 1;
    /// The arguments of an expression.
    pub(super) const DATA: u16 = 2;
    /// The value of a constant.
    pub(super) const VALUE: u16 = 1;
    /// A verdict, in place of a constant.
    pub(super) const VERDICT: u16 = 2;
}

/// The register that all expressions use: `NFT_REG_1`.
const REGISTER: u32 = 1;

/// A comparison operator: `NFT_CMP_*`.
#[derive(Clone, Copy, Debug)]
pub(super) enum Comparison {
    /// The values are equal.
    Equal,
    /// The values are different.
    Different,
}

/// The expressions of a rule.
#[derive(Debug, Default)]
pub(super) struct Steps(Attributes);

impl Steps {
    /// Returns the encoded list of the expressions.
    pub(super) fn attributes(&self) -> &Attributes {
        &self.0
    }

    /// Adds an expression.
    fn with(self, name: &str, data: &Attributes) -> Self {
        let step = Attributes::default()
            .with_text(step::NAME, name)
            .with_nested(step::DATA, data);
        Self(self.0.with_nested(step::ENTRY, &step))
    }

    /// Matches packets by their metadata. `key` is a constant of [`known`].
    pub(super) fn if_known(self, key: u32, comparison: Comparison, value: &[u8]) -> Self {
        let load = numbers(&[(1, REGISTER), (2, key)]);
        self.with("meta", &load).if_loaded(comparison, value)
    }

    /// Matches packets by the bytes at an offset in a header.
    pub(super) fn if_in_header(
        self,
        header: Header,
        offset: u32,
        comparison: Comparison,
        value: &[u8],
    ) -> Self {
        let header = match header {
            Header::Network => 1,
            Header::Transport => 2,
        };
        // All values of this module have at most 4 bytes.
        let size = u32::try_from(value.len()).unwrap_or(u32::MAX);
        let load = numbers(&[(1, REGISTER), (2, header), (3, offset), (4, size)]);
        self.with("payload", &load).if_loaded(comparison, value)
    }

    /// Matches packets by whether their address at this offset of the IPv4 header is one of Kiln.
    pub(super) fn if_of_kiln(self, offset: u32, comparison: Comparison) -> Self {
        let mask = Ipv4Addr::from_bits(u32::MAX << (u32::BITS - u32::from(PREFIX)));
        let value = |address| Attributes::default().with_address(step::VALUE, address);
        let load = numbers(&[(1, REGISTER), (2, 1), (3, offset), (4, 4)]);
        let cut = numbers(&[(1, REGISTER), (2, REGISTER), (3, 4)])
            .with_nested(4, &value(mask))
            .with_nested(5, &value(Ipv4Addr::UNSPECIFIED));
        self.with("payload", &load)
            .with("bitwise", &cut)
            .if_loaded(comparison, &FIRST_ADDRESS.octets())
    }

    /// Compares the value in the register.
    fn if_loaded(self, comparison: Comparison, value: &[u8]) -> Self {
        let comparison = match comparison {
            Comparison::Equal => 0,
            Comparison::Different => 1,
        };
        let value = Attributes::default().with(step::VALUE, value);
        let compare = numbers(&[(1, REGISTER), (2, comparison)]).with_nested(3, &value);
        self.with("cmp", &compare)
    }

    /// Changes the destination address of the packet, and the source address of the replies.
    pub(super) fn send_to(self, address: Ipv4Addr) -> Self {
        /// Destination NAT: `NFT_NAT_DNAT`.
        const RECEIVER: u32 = 1;
        let value = Attributes::default().with_address(step::VALUE, address);
        let load = numbers(&[(1, REGISTER)]).with_nested(2, &value);
        let family = u32::from(IPV4);
        let translate = numbers(&[(1, RECEIVER), (2, family), (3, REGISTER)]);
        self.with("immediate", &load).with("nat", &translate)
    }

    /// Drops the packet.
    pub(super) fn drop(self) -> Self {
        /// `NF_DROP`.
        const DROPPED: u32 = 0;
        self.end_with(DROPPED)
    }

    /// Ends the evaluation of the chain with a verdict.
    fn end_with(self, verdict: u32) -> Self {
        /// The register for the verdict: `NFT_REG_VERDICT`.
        const VERDICT_REGISTER: u32 = 0;
        let verdict = Attributes::default().with_nested(step::VERDICT, &numbers(&[(1, verdict)]));
        let load = numbers(&[(1, VERDICT_REGISTER)]).with_nested(2, &verdict);
        self.with("immediate", &load)
    }

    /// Replaces the source address with the address of the outgoing interface (masquerading).
    pub(super) fn hide_sender(self) -> Self {
        self.with("masq", &Attributes::default())
    }
}

/// The headers of a packet.
#[derive(Clone, Copy, Debug)]
pub(super) enum Header {
    /// The IPv4 header.
    Network,
    /// The TCP or UDP header.
    Transport,
}

/// The metadata of a packet: `NFT_META_*`.
pub(super) mod known {
    /// The index of the incoming interface.
    pub(in super::super) const INCOMING_INTERFACE: u32 = 4;
    /// The index of the outgoing interface.
    pub(in super::super) const OUTGOING_INTERFACE: u32 = 5;
    /// The transport protocol.
    pub(in super::super) const PROTOCOL: u32 = 16;
}
