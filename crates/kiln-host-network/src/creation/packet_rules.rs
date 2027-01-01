//! Packet rules for address translation (nftables).
//!
//! An nftables rule is a list of expressions, which the kernel evaluates in order. The expressions
//! load fields of a packet into a register and compare them. If all comparisons succeed, the last
//! expression translates or drops the packet.

use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;

use rustix::net::netlink::NETFILTER;

use super::netlink::{APPEND, Attributes, CREATE, Message, NetlinkSocket};
use crate::address_pairs::{FIRST_ADDRESS, PREFIX};
use crate::{GuestAddresses, HostNetwork, HostRules};

/// Starts a batch: `NFNL_MSG_BATCH_BEGIN`.
const FIRST: u16 = 16;

/// Ends a batch: `NFNL_MSG_BATCH_END`.
const LAST: u16 = 17;

/// The netfilter subsystem for nftables: `NFNL_SUBSYS_NFTABLES`.
const TABLES: u16 = 10;

/// Creates a table: `NFT_MSG_NEWTABLE`.
const NEW_TABLE: u16 = TABLES << 8;

/// Creates a chain: `NFT_MSG_NEWCHAIN`.
const NEW_CHAIN: u16 = TABLES << 8 | 3;

/// Creates a rule: `NFT_MSG_NEWRULE`.
const NEW_RULE: u16 = TABLES << 8 | 6;

/// The protocol family IPv4: `NFPROTO_IPV4`.
const IPV4: u8 = 2;

/// The attributes of tables, chains and rules: `NFTA_TABLE_*`, `NFTA_CHAIN_*` and `NFTA_RULE_*`.
mod object {
    /// The name of the table, for all three.
    pub(super) const TABLE: u16 = 1;
    /// The flags of a table.
    pub(super) const TABLE_FLAGS: u16 = 2;
    /// The name of a chain.
    pub(super) const CHAIN_NAME: u16 = 3;
    /// The hook of a chain, as nested attributes.
    pub(super) const CHAIN_HOOK: u16 = 4;
    /// In [`CHAIN_HOOK`]: the number of the hook.
    pub(super) const HOOK_NUMBER: u16 = 1;
    /// In [`CHAIN_HOOK`]: the priority among the chains of the hook.
    pub(super) const HOOK_PRIORITY: u16 = 2;
    /// The type of a chain.
    pub(super) const CHAIN_KIND: u16 = 7;
    /// The chain of a rule.
    pub(super) const RULE_CHAIN: u16 = 2;
    /// The expressions of a rule.
    pub(super) const RULE_STEPS: u16 = 4;
}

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

/// The flag of a table that is removed with the socket that created it: `NFT_TABLE_F_OWNER`.
const OWNED: u32 = 2;

/// The point in packet processing at which a chain is evaluated.
#[derive(Clone, Copy, Debug)]
enum Hook {
    /// On reception, before connection tracking.
    Arriving,
    /// On reception, before routing.
    Incoming,
    /// Before transmission, after routing.
    Outgoing,
}

impl Hook {
    /// Returns the name of the chain.
    fn chain(self) -> &'static str {
        match self {
            Self::Arriving => "arriving",
            Self::Incoming => "incoming",
            Self::Outgoing => "outgoing",
        }
    }

    /// Returns the type of the chain.
    fn chain_kind(self) -> &'static str {
        match self {
            Self::Arriving => "filter",
            Self::Incoming | Self::Outgoing => "nat",
        }
    }

    /// Returns the number of the hook (`NF_INET_*`) and the priority of the chain (`NF_IP_PRI_*`).
    fn position(self) -> (u32, i32) {
        match self {
            Self::Arriving => (0, -300),
            Self::Incoming => (0, -100),
            Self::Outgoing => (4, 100),
        }
    }
}

/// A comparison operator: `NFT_CMP_*`.
#[derive(Clone, Copy, Debug)]
enum Comparison {
    /// The values are equal.
    Equal,
    /// The values are different.
    Different,
}

/// The expressions of a rule.
#[derive(Debug, Default)]
struct Steps(Attributes);

impl Steps {
    /// Adds an expression.
    fn with(self, name: &str, data: &Attributes) -> Self {
        let step = Attributes::default()
            .with_text(step::NAME, name)
            .with_nested(step::DATA, data);
        Self(self.0.with_nested(step::ENTRY, &step))
    }

    /// Matches packets by their metadata. `key` is a constant of [`known`].
    fn if_known(self, key: u32, comparison: Comparison, value: &[u8]) -> Self {
        let load = numbers(&[(1, REGISTER), (2, key)]);
        self.with("meta", &load).if_loaded(comparison, value)
    }

    /// Matches packets by the bytes at an offset in a header.
    fn if_in_header(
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
    fn if_of_kiln(self, offset: u32, comparison: Comparison) -> Self {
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
    fn send_to(self, address: Ipv4Addr) -> Self {
        /// Destination NAT: `NFT_NAT_DNAT`.
        const RECEIVER: u32 = 1;
        let value = Attributes::default().with_address(step::VALUE, address);
        let load = numbers(&[(1, REGISTER)]).with_nested(2, &value);
        let family = u32::from(IPV4);
        let translate = numbers(&[(1, RECEIVER), (2, family), (3, REGISTER)]);
        self.with("immediate", &load).with("nat", &translate)
    }

    /// Drops the packet.
    fn drop(self) -> Self {
        /// The register for the verdict: `NFT_REG_VERDICT`.
        const VERDICT_REGISTER: u32 = 0;
        /// `NF_DROP`.
        const DROPPED: u32 = 0;
        let verdict = Attributes::default().with_nested(step::VERDICT, &numbers(&[(1, DROPPED)]));
        let load = numbers(&[(1, VERDICT_REGISTER)]).with_nested(2, &verdict);
        self.with("immediate", &load)
    }

    /// Replaces the source address with the address of the outgoing interface (masquerading).
    fn hide_sender(self) -> Self {
        self.with("masq", &Attributes::default())
    }
}

/// The headers of a packet.
#[derive(Clone, Copy, Debug)]
enum Header {
    /// The IPv4 header.
    Network,
    /// The TCP or UDP header.
    Transport,
}

/// The metadata of a packet: `NFT_META_*`.
mod known {
    /// The index of the incoming interface.
    pub(super) const INCOMING_INTERFACE: u32 = 4;
    /// The index of the outgoing interface.
    pub(super) const OUTGOING_INTERFACE: u32 = 5;
    /// The transport protocol.
    pub(super) const PROTOCOL: u32 = 16;
}

/// The offset of the source address in the IPv4 header.
const SENDER: u32 = 12;

/// The offset of the destination address in the IPv4 header.
const RECEIVER: u32 = 16;

/// The offset of the destination port in the TCP and UDP headers.
const RECEIVER_PORT: u32 = 2;

/// The numbers of the protocols for DNS: UDP and TCP.
const NAME_SERVER_PROTOCOLS: [u8; 2] = [17, 6];

/// The DNS port.
const NAME_SERVER_PORT: u16 = 53;

/// A socket for the packet rules of a network namespace.
#[derive(Debug)]
pub(crate) struct PacketRules(NetlinkSocket);

impl PacketRules {
    /// Opens a socket for the network namespace of the current thread.
    pub(crate) fn open() -> io::Result<Self> {
        NetlinkSocket::open(Some(NETFILTER)).map(Self)
    }

    /// Creates the rules in the namespace of a guest:
    ///
    /// - Packets from the host are forwarded to the guest.
    /// - Packets from the guest receive the source address of the namespace.
    /// - DNS queries to the gateway are forwarded to the name server.
    ///
    /// The rules are removed with the namespace.
    pub(crate) fn connect_guest(
        mut self,
        uplink: u32,
        host: Ipv4Addr,
        addresses: GuestAddresses,
        name_server: Option<Ipv4Addr>,
    ) -> io::Result<()> {
        let table = Table("kiln");
        let uplink = uplink.to_ne_bytes();
        let mut messages = vec![
            table.create(0),
            table.chain(Hook::Incoming),
            table.chain(Hook::Outgoing),
        ];
        for (server, protocol) in name_server
            .into_iter()
            .flat_map(|server| NAME_SERVER_PROTOCOLS.map(|protocol| (server, protocol)))
        {
            let steps = Steps::default()
                .if_in_header(
                    Header::Network,
                    RECEIVER,
                    Comparison::Equal,
                    &addresses.gateway.octets(),
                )
                .if_known(known::PROTOCOL, Comparison::Equal, &[protocol])
                .if_in_header(
                    Header::Transport,
                    RECEIVER_PORT,
                    Comparison::Equal,
                    &NAME_SERVER_PORT.to_be_bytes(),
                )
                .send_to(server);
            messages.push(table.rule(Hook::Incoming, &steps));
        }
        let come_in = Steps::default()
            .if_in_header(Header::Network, SENDER, Comparison::Equal, &host.octets())
            .if_known(known::INCOMING_INTERFACE, Comparison::Equal, &uplink)
            .send_to(addresses.guest);
        let go_out = Steps::default()
            .if_known(known::OUTGOING_INTERFACE, Comparison::Equal, &uplink)
            .hide_sender();
        messages.push(table.rule(Hook::Incoming, &come_in));
        messages.push(table.rule(Hook::Outgoing, &go_out));
        self.apply(&messages)
    }

    /// Creates the rules on the host for the guest with this address, which is connected to
    /// `interface`:
    ///
    /// - Packets from the guest to other hosts receive the source address of the host.
    /// - Packets to other VMs are dropped on arrival. The namespaces of other VMs accept only
    ///   packets from the host, but a rule of the administrator that replaces the source address of
    ///   all packets would make these look like packets from the host.
    /// - Packets with a forged source address are dropped. The rules in the namespace do not
    ///   translate invalid packets, so a guest could otherwise send them with any source address.
    pub(crate) fn let_out(mut self, interface: u32, address: Ipv4Addr) -> io::Result<HostRules> {
        let name = format!("kiln-{interface}");
        let table = Table(&name);
        let interface = interface.to_ne_bytes();
        let steps = Steps::default()
            .if_in_header(
                Header::Network,
                SENDER,
                Comparison::Equal,
                &address.octets(),
            )
            .if_of_kiln(RECEIVER, Comparison::Different)
            .if_known(known::OUTGOING_INTERFACE, Comparison::Different, &interface)
            .hide_sender();
        let forged = Steps::default()
            .if_known(known::INCOMING_INTERFACE, Comparison::Equal, &interface)
            .if_in_header(
                Header::Network,
                SENDER,
                Comparison::Different,
                &address.octets(),
            )
            .drop();
        let to_others = Steps::default()
            .if_known(known::INCOMING_INTERFACE, Comparison::Equal, &interface)
            .if_of_kiln(RECEIVER, Comparison::Equal)
            .if_in_header(
                Header::Network,
                RECEIVER,
                Comparison::Different,
                &HostNetwork::host_for(address).octets(),
            )
            .drop();
        self.apply(&[
            table.create(OWNED),
            table.chain(Hook::Arriving),
            table.rule(Hook::Arriving, &forged),
            table.rule(Hook::Arriving, &to_others),
            table.chain(Hook::Outgoing),
            table.rule(Hook::Outgoing, &steps),
        ])?;
        Ok(OwnedFd::from(self.0).into())
    }

    /// Explains the error of [`Self::let_out`] on a host with too many networks. The kernel accepts
    /// at most 1,024 chains for each hook (`MAX_HOOK_COUNT`), and each network adds one.
    pub(crate) fn explain(error: io::Error) -> io::Error {
        match error.kind() {
            ErrorKind::ArgumentListTooLong => io::Error::new(
                error.kind(),
                "Linux permits about 1,000 networks of Kiln on a host",
            ),
            _ => error,
        }
    }

    /// Applies all messages as one transaction.
    fn apply(&mut self, messages: &[Message]) -> io::Result<()> {
        let [high, low] = TABLES.to_be_bytes();
        let limit = |kind| Message {
            kind,
            flags: 0,
            // struct nfgenmsg, with the subsystem of the batch.
            content: vec![0, 0, high, low],
        };
        self.0
            .request_all(Some(&limit(FIRST)), messages, Some(&limit(LAST)))
    }
}

/// The name of a table.
#[derive(Clone, Copy, Debug)]
struct Table<'name>(&'name str);

impl Table<'_> {
    /// Returns the message that creates the table.
    fn create(self, flags: u32) -> Message {
        let attributes = self.attributes();
        let flags = flags.to_be_bytes();
        message(
            NEW_TABLE,
            CREATE,
            &attributes.with(object::TABLE_FLAGS, &flags),
        )
    }

    /// Returns the message that creates the chain for a hook.
    fn chain(self, hook: Hook) -> Message {
        let (number, priority) = hook.position();
        let place = Attributes::default()
            .with(object::HOOK_NUMBER, &number.to_be_bytes())
            .with(object::HOOK_PRIORITY, &priority.to_be_bytes());
        let attributes = self
            .attributes()
            .with_text(object::CHAIN_NAME, hook.chain())
            .with_nested(object::CHAIN_HOOK, &place)
            .with_text(object::CHAIN_KIND, hook.chain_kind());
        message(NEW_CHAIN, CREATE, &attributes)
    }

    /// Returns the message that appends a rule to the chain for a hook.
    fn rule(self, hook: Hook, steps: &Steps) -> Message {
        let attributes = self
            .attributes()
            .with_text(object::RULE_CHAIN, hook.chain())
            .with_nested(object::RULE_STEPS, &steps.0);
        message(NEW_RULE, APPEND, &attributes)
    }

    /// Returns the attribute with the name of the table.
    fn attributes(self) -> Attributes {
        Attributes::default().with_text(object::TABLE, self.0)
    }
}

/// Returns a message whose content starts with `struct nfgenmsg`.
fn message(kind: u16, flags: u16, attributes: &Attributes) -> Message {
    Message {
        kind,
        flags,
        content: attributes.after(&[IPV4, 0, 0, 0]),
    }
}

/// Returns integer attributes from pairs of type and value.
fn numbers(values: &[(u16, u32)]) -> Attributes {
    let values = values.iter();
    values.fold(Attributes::default(), |attributes, (kind, value)| {
        attributes.with(*kind, &value.to_be_bytes())
    })
}
