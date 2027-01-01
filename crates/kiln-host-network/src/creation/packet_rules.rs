//! Packet rules for address translation and isolation (nftables).
//!
//! As much as possible happens in the namespace of the VM. The host evaluates its rules for the
//! packets of all VMs and of other programs, so the cost of a rule there grows with the number of
//! VMs (decision 0299).

mod steps;

use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;

use rustix::net::netlink::NETFILTER;

use super::netlink::{APPEND, Attributes, CREATE, Message, NetlinkSocket, attribute};
use crate::address_pairs::AddressPair;
use crate::flow_limit::{FLOW_TIMES, FlowTime, TIME_AFTER_END};
use crate::{GuestAddresses, HostRules};
use steps::{Comparison, Header, Steps, connection, known};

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

/// Queries a chain: `NFT_MSG_GETCHAIN`.
const GET_CHAIN: u16 = TABLES << 8 | 4;

/// Creates a rule: `NFT_MSG_NEWRULE`.
const NEW_RULE: u16 = TABLES << 8 | 6;

/// Creates a set: `NFT_MSG_NEWSET`.
const NEW_SET: u16 = TABLES << 8 | 9;

/// The protocol family IPv4: `NFPROTO_IPV4`.
const IPV4: u8 = 2;

/// The attributes of tables, chains, rules and sets: `NFTA_TABLE_*`, `NFTA_CHAIN_*`, `NFTA_RULE_*`
/// and `NFTA_SET_*`.
mod object {
    /// The name of the table, for all of them.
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
    /// The name of a set.
    pub(super) const SET_NAME: u16 = 2;
    /// The flags of a set.
    pub(super) const SET_FLAGS: u16 = 3;
    /// The size of a key, in bytes.
    pub(super) const SET_KEY_SIZE: u16 = 5;
    /// The description of a set, as nested attributes.
    pub(super) const SET_DESCRIPTION: u16 = 9;
    /// In [`SET_DESCRIPTION`]: the maximum number of elements.
    pub(super) const SET_CAPACITY: u16 = 1;
    /// The number of a set within a transaction.
    pub(super) const SET_NUMBER: u16 = 10;
}

/// The flag of a table that is removed with the socket that created it: `NFT_TABLE_F_OWNER`.
const OWNED: u32 = 2;

/// The flags of a set whose elements are added by rules and expire:
/// `NFT_SET_TIMEOUT | NFT_SET_EVAL`.
const DYNAMIC: u32 = 0x10 | 0x20;

/// The table in the namespace of a VM. On the host, the administrator can create a table with this
/// name, whose chain [`Hook::Outgoing`] serves all VMs.
const TABLE: Table<'_> = Table("kiln");

/// The set of the connections of a guest.
const FLOWS: &str = "flows";

/// The mark of a connection that the guest has opened.
const OPENED: u32 = 1;

/// The mark of such a connection after one side has closed it.
const ENDING: u32 = 2;

/// The point in packet processing at which a chain is evaluated.
#[derive(Clone, Copy, Debug)]
enum Hook {
    /// On reception, after the assignment to a connection.
    Assigned,
    /// On reception, before routing.
    Incoming,
    /// Before transmission, after routing.
    Outgoing,
    /// Before transmission, after address translation.
    Leaving,
}

impl Hook {
    /// Returns the name of the chain.
    fn chain(self) -> &'static str {
        match self {
            Self::Assigned => "assigned",
            Self::Incoming => "incoming",
            Self::Outgoing => "outgoing",
            Self::Leaving => "leaving",
        }
    }

    /// Returns the type of the chain.
    fn chain_kind(self) -> &'static str {
        match self {
            Self::Assigned | Self::Leaving => "filter",
            Self::Incoming | Self::Outgoing => "nat",
        }
    }

    /// Returns the number of the hook (`NF_INET_*`) and the priority of the chain. Linux assigns
    /// packets to connections at -200, and translates addresses at -100 and 100.
    fn position(self) -> (u32, i32) {
        match self {
            Self::Assigned => (0, -150),
            Self::Incoming => (0, -100),
            Self::Outgoing => (4, 100),
            Self::Leaving => (4, 150),
        }
    }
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
    /// - Packets to other VMs, and packets with a forged source address, are dropped.
    ///
    /// The rules are removed with the namespace.
    pub(crate) fn connect_guest(
        &mut self,
        uplink: u32,
        pair: AddressPair,
        addresses: GuestAddresses,
        name_server: Option<Ipv4Addr>,
    ) -> io::Result<()> {
        let uplink = uplink.to_ne_bytes();
        let mut messages = vec![
            TABLE.create(0),
            TABLE.chain(Hook::Incoming),
            TABLE.chain(Hook::Outgoing),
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
            messages.push(TABLE.rule(Hook::Incoming, &steps));
        }
        let come_in = Steps::default()
            .if_in_header(
                Header::Network,
                SENDER,
                Comparison::Equal,
                &pair.host.octets(),
            )
            .if_known(known::INCOMING_INTERFACE, Comparison::Equal, &uplink)
            .send_to(addresses.guest);
        let go_out = Steps::default()
            .if_known(known::OUTGOING_INTERFACE, Comparison::Equal, &uplink)
            .hide_sender();
        messages.push(TABLE.rule(Hook::Incoming, &come_in));
        messages.push(TABLE.rule(Hook::Outgoing, &go_out));
        messages.extend(Self::isolation(uplink, pair));
        self.apply(&messages)
    }

    /// Creates the rules in the namespace that limit the number of connections that the guest opens
    /// through `tap`. Linux tracks each of them in the namespace and on the host.
    /// [`Self::connect_guest`] must come first.
    ///
    /// A set contains these connections, for as long as the host tracks them. If the set is full,
    /// the first packet of a further connection is dropped. The mark of a connection tells whether
    /// the guest has opened it, because packets in both directions extend its time on the host.
    pub(crate) fn limit_flows(&mut self, tap: u32, uplink: u32, limit: u32) -> io::Result<()> {
        let hook = Hook::Assigned;
        let from = |interface: u32| {
            let interface = interface.to_ne_bytes();
            Steps::default().if_known(known::INCOMING_INTERFACE, Comparison::Equal, &interface)
        };
        let marked =
            |steps: Steps, mark: u32| steps.if_connection(connection::MARK, &mark.to_ne_bytes());
        let in_state =
            |steps: Steps, state: u32| steps.if_connection(connection::STATE, &state.to_ne_bytes());
        let of = |steps: Steps, protocol| steps.if_connection(connection::PROTOCOL, &[protocol]);
        let opened = || marked(Steps::default(), OPENED);

        let opening = in_state(from(tap), connection::NEW).mark_connection(OPENED);
        let end_from_outside = marked(from(uplink), OPENED)
            .if_ends_connection()
            .mark_connection(ENDING);
        // An error message does not extend the time of its connection.
        let error = in_state(opened(), connection::RELATED).accept();
        // The end counts once it leaves the namespace. The host never sees a packet that expires
        // here, and would continue to track the connection.
        let to_uplink = Steps::default().if_known(
            known::OUTGOING_INTERFACE,
            Comparison::Equal,
            &uplink.to_ne_bytes(),
        );
        let end_from_guest = marked(to_uplink, OPENED)
            .if_ends_connection()
            .mark_connection(ENDING)
            .remember_connection(FLOWS, TIME_AFTER_END);

        let mut messages = vec![
            TABLE.chain(hook),
            TABLE.set(FLOWS, connection::IDENTITY_SIZE, limit),
            TABLE.rule(hook, &opening),
            TABLE.rule(hook, &end_from_outside),
            TABLE.rule(hook, &error),
        ];
        for (kind, time) in FLOW_TIMES {
            let steps = match kind {
                FlowTime::Ending => marked(Steps::default(), ENDING),
                FlowTime::NewTcp => in_state(of(opened(), connection::TCP), connection::NEW),
                FlowTime::NewUdp => in_state(of(opened(), connection::UDP), connection::NEW),
                FlowTime::Udp => of(opened(), connection::UDP),
                FlowTime::Icmp => of(opened(), connection::ICMP),
                FlowTime::Other => opened(),
            };
            let steps = steps.remember_connection(FLOWS, time).accept();
            messages.push(TABLE.rule(hook, &steps));
        }
        let too_many = in_state(opened(), connection::NEW).drop();
        messages.push(TABLE.rule(hook, &too_many));
        messages.push(TABLE.rule(Hook::Leaving, &end_from_guest));
        self.apply(&messages)
    }

    /// Creates the rule on the host that replaces the source address of packets from a guest to
    /// other hosts with the address of the host. The guest has this address, and is connected to
    /// `interface`.
    ///
    /// The administrator can create one such rule for all VMs. Kiln then adds none.
    pub(crate) fn let_out(mut self, interface: u32, address: Ipv4Addr) -> io::Result<HostRules> {
        if !self.has_shared_rule() {
            let name = format!("kiln-{interface}");
            let table = Table(&name);
            let steps = Steps::default()
                .if_in_header(
                    Header::Network,
                    SENDER,
                    Comparison::Equal,
                    &address.octets(),
                )
                .if_of_kiln(RECEIVER, Comparison::Different)
                .if_known(
                    known::OUTGOING_INTERFACE,
                    Comparison::Different,
                    &interface.to_ne_bytes(),
                )
                .hide_sender();
            self.apply(&[
                table.create(OWNED),
                table.chain(Hook::Outgoing),
                table.rule(Hook::Outgoing, &steps),
            ])?;
        }
        Ok(OwnedFd::from(self.0).into())
    }

    /// Returns whether the administrator has created the chain for all VMs.
    fn has_shared_rule(&mut self) -> bool {
        let name = TABLE
            .attributes()
            .with_text(object::CHAIN_NAME, Hook::Outgoing.chain());
        let chain = self.0.ask(&message(GET_CHAIN, 0, &name));
        // The kernel evaluates only chains with a hook.
        chain.is_ok_and(|chain| {
            let attributes = chain.get(MESSAGE_HEADER.len()..).unwrap_or_default();
            attribute(attributes, object::CHAIN_HOOK).is_some()
        })
    }

    /// Explains the error of [`Self::let_out`] on a host with too many networks. The kernel accepts
    /// at most 1,024 chains for each hook (`MAX_HOOK_COUNT`), and each network adds one.
    pub(crate) fn explain(error: io::Error) -> io::Error {
        match error.kind() {
            ErrorKind::ArgumentListTooLong => io::Error::new(
                error.kind(),
                "Linux permits about 1,000 networks of Kiln on a host without a shared rule for \
                 them, which the guide for host operation describes",
            ),
            _ => error,
        }
    }

    /// Returns the messages that create the rules for the protection of the host and other VMs:
    ///
    /// - Packets to other VMs are dropped. Their namespaces accept only packets from the host, but
    ///   a rule of the administrator that replaces the source address of all packets would make
    ///   these look like packets from the host.
    /// - Packets that do not have the source address of the namespace are dropped. Linux
    ///   does not translate invalid packets, so a guest could otherwise send them with any source
    ///   address.
    fn isolation(uplink: [u8; 4], pair: AddressPair) -> [Message; 3] {
        let leaving =
            || Steps::default().if_known(known::OUTGOING_INTERFACE, Comparison::Equal, &uplink);
        let differs = |steps: Steps, offset, address: Ipv4Addr| {
            let address = address.octets();
            steps.if_in_header(Header::Network, offset, Comparison::Different, &address)
        };
        let to_kiln = leaving().if_of_kiln(RECEIVER, Comparison::Equal);
        let to_others = differs(to_kiln, RECEIVER, pair.host).drop();
        let forged = differs(leaving(), SENDER, pair.own).drop();
        [
            TABLE.chain(Hook::Leaving),
            TABLE.rule(Hook::Leaving, &to_others),
            TABLE.rule(Hook::Leaving, &forged),
        ]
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
            .with_nested(object::RULE_STEPS, steps.attributes());
        message(NEW_RULE, APPEND, &attributes)
    }

    /// Returns the message that creates a set for at most `capacity` elements. Rules add the
    /// elements, which expire.
    fn set(self, name: &str, key_size: u32, capacity: u32) -> Message {
        let description = numbers(&[(object::SET_CAPACITY, capacity)]);
        let attributes = self
            .attributes()
            .with_text(object::SET_NAME, name)
            .with(object::SET_FLAGS, &DYNAMIC.to_be_bytes())
            .with(object::SET_KEY_SIZE, &key_size.to_be_bytes())
            .with_nested(object::SET_DESCRIPTION, &description)
            // Each transaction of Kiln creates at most one set.
            .with(object::SET_NUMBER, &1_u32.to_be_bytes());
        message(NEW_SET, CREATE, &attributes)
    }

    /// Returns the attribute with the name of the table.
    fn attributes(self) -> Attributes {
        Attributes::default().with_text(object::TABLE, self.0)
    }
}

/// The header of a message, `struct nfgenmsg`: the protocol family, and a version and a number that
/// are zero.
const MESSAGE_HEADER: [u8; 4] = [IPV4, 0, 0, 0];

/// Returns a message whose content starts with [`MESSAGE_HEADER`].
fn message(kind: u16, flags: u16, attributes: &Attributes) -> Message {
    Message {
        kind,
        flags,
        content: attributes.after(&MESSAGE_HEADER),
    }
}

/// Returns integer attributes from pairs of type and value.
fn numbers(values: &[(u16, u32)]) -> Attributes {
    let values = values.iter();
    values.fold(Attributes::default(), |attributes, (kind, value)| {
        attributes.with(*kind, &value.to_be_bytes())
    })
}
