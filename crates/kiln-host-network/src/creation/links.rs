//! Network interfaces and their addresses (rtnetlink).

use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, BorrowedFd};

use kiln_units::MacAddress;

use super::netlink::{Attributes, CREATE, Message, NetlinkSocket, attribute};

/// Creates or changes an interface: `RTM_NEWLINK`.
const NEW_LINK: u16 = 16;

/// Queries an interface: `RTM_GETLINK`.
const GET_LINK: u16 = 18;

/// Assigns an address to an interface: `RTM_NEWADDR`.
const NEW_ADDRESS: u16 = 20;

/// Adds a route: `RTM_NEWROUTE`.
const NEW_ROUTE: u16 = 24;

/// Adds an entry to the ARP table: `RTM_NEWNEIGH`.
const NEW_NEIGHBOR: u16 = 28;

/// The family of IPv4 addresses: `AF_INET`.
const IPV4: u8 = 2;

/// The size of `struct ifinfomsg`, which precedes the attributes of an interface.
const LINK_HEADER_SIZE: usize = 16;

/// The flag of an enabled interface: `IFF_UP`.
const UP: u32 = 1;

/// The attributes of an interface: `IFLA_*`.
mod link {
    /// The MAC address.
    pub(super) const MAC_ADDRESS: u16 = 1;
    /// The name.
    pub(super) const NAME: u16 = 3;
    /// The index of the other end.
    pub(super) const PEER: u16 = 5;
    /// The type of the interface, as nested attributes.
    pub(super) const INFO: u16 = 18;
    /// The namespace of the new interface, as a file descriptor.
    pub(super) const NAMESPACE: u16 = 28;
    /// The number of transmit queues.
    pub(super) const SEND_QUEUES: u16 = 31;
    /// The number of receive queues.
    pub(super) const RECEIVE_QUEUES: u16 = 32;
    /// In [`INFO`]: the name of the type.
    pub(super) const INFO_KIND: u16 = 1;
    /// In [`INFO`]: the attributes specific to the type.
    pub(super) const INFO_DATA: u16 = 2;
    /// In [`INFO_DATA`] of a veth pair: the other end.
    pub(super) const PAIR_PEER: u16 = 1;
}

/// The attributes of an address: `IFA_*`.
mod address {
    /// The address at the other end.
    pub(super) const PEER: u16 = 1;
    /// The address of the interface.
    pub(super) const OWN: u16 = 2;
    /// The flags.
    pub(super) const FLAGS: u16 = 8;
    /// In [`FLAGS`]: the kernel adds no route to the network of the address:
    /// `IFA_F_NOPREFIXROUTE`.
    pub(super) const NO_ROUTE: u32 = 0x200;
}

/// The attributes of a route, `RTA_*`, and the values in its header.
mod route {
    /// The destination.
    pub(super) const DESTINATION: u16 = 1;
    /// The index of the interface.
    pub(super) const INTERFACE: u16 = 4;
    /// The next hop.
    pub(super) const GATEWAY: u16 = 5;
    /// The main routing table: `RT_TABLE_MAIN`.
    pub(super) const MAIN_TABLE: u8 = 254;
    /// The origin of the route to the network of an address: `RTPROT_KERNEL`. Services that manage
    /// the network keep such routes.
    pub(super) const BY_KERNEL: u8 = 2;
    /// The origin of a route that an administrator has added: `RTPROT_STATIC`.
    pub(super) const BY_ADMINISTRATOR: u8 = 4;
    /// The scope of a route through a gateway: `RT_SCOPE_UNIVERSE`.
    pub(super) const EVERYWHERE: u8 = 0;
    /// The scope of a route to directly connected hosts: `RT_SCOPE_LINK`.
    pub(super) const ON_LINK: u8 = 253;
    /// The type of a usual route: `RTN_UNICAST`.
    pub(super) const UNICAST: u8 = 1;
}

/// The attributes of an entry of the ARP table: `NDA_*`.
mod neighbor {
    /// The IP address.
    pub(super) const ADDRESS: u16 = 1;
    /// The MAC address.
    pub(super) const MAC_ADDRESS: u16 = 2;
}

/// A new network interface.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NewLink<'name> {
    /// The name.
    pub(crate) name: &'name str,
    /// The MAC address. `systemd-udevd` can change the address of an interface later, but not one
    /// that was specified at the creation.
    pub(crate) mac_address: MacAddress,
}

impl NewLink<'_> {
    /// Returns the attributes of the interface.
    fn attributes(self) -> Attributes {
        with_one_queue(Attributes::default())
            .with_text(link::NAME, self.name)
            .with(link::MAC_ADDRESS, &self.mac_address.octets())
    }
}

/// A network interface.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Link {
    /// The index in its namespace.
    pub(crate) index: u32,
    /// The index of the other end in the namespace of that end, or zero if there is no other end.
    pub(crate) peer: u32,
}

/// The interfaces of a network namespace.
#[derive(Debug)]
pub(crate) struct Links(NetlinkSocket);

impl Links {
    /// Opens a socket for the network namespace of the current thread.
    pub(crate) fn open() -> io::Result<Self> {
        // `NETLINK_ROUTE` has the number zero, which rustix represents as `None`.
        NetlinkSocket::open(None).map(Self)
    }

    /// Creates a veth pair, with one end in this namespace and the other in `other_namespace`.
    ///
    /// Each interface has one queue per direction. By default, Linux creates one per CPU of the
    /// host and uses only the first, but announces all of them. udev and other services then
    /// handle these events while clones of a VM start (decision 0105).
    pub(crate) fn connect(
        &mut self,
        new: NewLink<'_>,
        other_namespace: BorrowedFd<'_>,
        other: NewLink<'_>,
    ) -> io::Result<()> {
        let other = other
            .attributes()
            .with(link::NAMESPACE, &other_namespace.as_raw_fd().to_ne_bytes());
        let pair = Attributes::default().with(link::PAIR_PEER, &other.after(&link_header(0, 0)));
        let kind = Attributes::default()
            .with_text(link::INFO_KIND, "veth")
            .with_nested(link::INFO_DATA, &pair);
        let attributes = new.attributes().with_nested(link::INFO, &kind);
        self.0.request(&Message {
            kind: NEW_LINK,
            flags: CREATE,
            content: attributes.after(&link_header(0, 0)),
        })
    }

    /// Returns the interface with this name.
    pub(crate) fn find(&mut self, name: &str) -> io::Result<Link> {
        let attributes = Attributes::default().with_text(link::NAME, name);
        let answer = self.0.ask(&Message {
            kind: GET_LINK,
            flags: 0,
            content: attributes.after(&link_header(0, 0)),
        })?;
        let index = answer.get(4..).and_then(number);
        let attributes = answer.get(LINK_HEADER_SIZE..).unwrap_or_default();
        Ok(Link {
            index: index.ok_or(ErrorKind::InvalidData)?,
            peer: attribute(attributes, link::PEER)
                .and_then(number)
                .unwrap_or(0),
        })
    }

    /// Changes the MAC address of an interface.
    pub(crate) fn set_mac_address(&mut self, index: u32, address: MacAddress) -> io::Result<()> {
        let attributes = Attributes::default().with(link::MAC_ADDRESS, &address.octets());
        self.0.request(&Message {
            kind: NEW_LINK,
            flags: 0,
            content: attributes.after(&link_header(index, 0)),
        })
    }

    /// Assigns an address to an interface, and enables it.
    pub(crate) fn set_up(&mut self, index: u32, own: Ipv4Addr, prefix: u8) -> io::Result<()> {
        self.assign(index, own, prefix, 0)?;
        self.enable(index)
    }

    /// Enables an interface.
    pub(crate) fn enable(&mut self, index: u32) -> io::Result<()> {
        self.0.request(&Message {
            kind: NEW_LINK,
            flags: 0,
            content: link_header(index, UP).to_vec(),
        })
    }

    /// Reserves a network for an enabled interface, unless another interface has the same network.
    /// Returns whether the network was unused. [`Self::assign_reserved`] must follow.
    ///
    /// The reservation is the route to the network. Linux refuses a second route to a network, but
    /// not a second interface with the same address. Without [`address::NO_ROUTE`], the kernel adds
    /// such a route for each address, so this function also recognizes the networks of others.
    pub(crate) fn reserve(
        &mut self,
        index: u32,
        network: Ipv4Addr,
        prefix: u8,
    ) -> io::Result<bool> {
        let attributes = Attributes::default()
            .with_address(route::DESTINATION, network)
            .with(route::INTERFACE, &index.to_ne_bytes());
        let header = route_header(prefix, route::BY_KERNEL, route::ON_LINK);
        let added = self.0.request(&Message {
            kind: NEW_ROUTE,
            flags: CREATE,
            content: attributes.after(&header),
        });
        match added {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(false),
            added => added.map(|()| true),
        }
    }

    /// Assigns an address in a network that [`Self::reserve`] has reserved for the interface.
    pub(crate) fn assign_reserved(
        &mut self,
        index: u32,
        own: Ipv4Addr,
        prefix: u8,
    ) -> io::Result<()> {
        self.assign(index, own, prefix, address::NO_ROUTE)
    }

    /// Assigns an address with these flags to an interface.
    fn assign(&mut self, index: u32, own: Ipv4Addr, prefix: u8, flags: u32) -> io::Result<()> {
        let attributes = Attributes::default()
            .with_address(address::OWN, own)
            .with_address(address::PEER, own)
            .with(address::FLAGS, &flags.to_ne_bytes());
        let [first, second, third, fourth] = index.to_ne_bytes();
        // struct ifaddrmsg, with global scope. Its field for flags is too small for all of them.
        let header = [IPV4, prefix, 0, 0, first, second, third, fourth];
        self.0.request(&Message {
            kind: NEW_ADDRESS,
            flags: CREATE,
            content: attributes.after(&header),
        })
    }

    /// Adds a permanent entry to the ARP table, for an enabled interface. Linux has one table for
    /// all network namespaces, whose limit does not apply to permanent entries.
    pub(crate) fn add_neighbor(
        &mut self,
        index: u32,
        address: Ipv4Addr,
        mac_address: MacAddress,
    ) -> io::Result<()> {
        /// The state of a permanent entry: `NUD_PERMANENT`.
        const PERMANENT: u16 = 0x80;
        let attributes = Attributes::default()
            .with_address(neighbor::ADDRESS, address)
            .with(neighbor::MAC_ADDRESS, &mac_address.octets());
        // struct ndmsg: the family with padding, the interface, the state, and no flags or type.
        let mut header = [0; 12];
        header[0] = IPV4;
        header[4..8].copy_from_slice(&index.to_ne_bytes());
        header[8..10].copy_from_slice(&PERMANENT.to_ne_bytes());
        self.0.request(&Message {
            kind: NEW_NEIGHBOR,
            flags: CREATE,
            content: attributes.after(&header),
        })
    }

    /// Adds a default route.
    pub(crate) fn set_gateway(&mut self, gateway: Ipv4Addr) -> io::Result<()> {
        let attributes = Attributes::default().with_address(route::GATEWAY, gateway);
        // A prefix length of 0 matches all addresses.
        let header = route_header(0, route::BY_ADMINISTRATOR, route::EVERYWHERE);
        self.0.request(&Message {
            kind: NEW_ROUTE,
            flags: CREATE,
            content: attributes.after(&header),
        })
    }
}

/// Returns a `struct rtmsg` for a route of the main table, with this origin and scope.
fn route_header(prefix: u8, origin: u8, scope: u8) -> [u8; 12] {
    let (table, kind) = (route::MAIN_TABLE, route::UNICAST);
    [IPV4, prefix, 0, 0, table, origin, scope, kind, 0, 0, 0, 0]
}

/// Adds the attributes of an interface with one queue per direction.
fn with_one_queue(attributes: Attributes) -> Attributes {
    [link::SEND_QUEUES, link::RECEIVE_QUEUES]
        .into_iter()
        .fold(attributes, |attributes, kind| {
            attributes.with(kind, &1_u32.to_ne_bytes())
        })
}

/// Returns a `struct ifinfomsg`. `index` is zero for a new interface, or one that is identified by
/// its name. `turned_on` contains the flags to set.
fn link_header(index: u32, turned_on: u32) -> [u8; LINK_HEADER_SIZE] {
    let mut header = [0; LINK_HEADER_SIZE];
    header[4..8].copy_from_slice(&index.to_ne_bytes());
    header[8..12].copy_from_slice(&turned_on.to_ne_bytes());
    // The mask of the flags to change.
    header[12..].copy_from_slice(&turned_on.to_ne_bytes());
    header
}

/// Parses the integer at the start of `bytes`.
fn number(bytes: &[u8]) -> Option<u32> {
    bytes.first_chunk().copied().map(u32::from_ne_bytes)
}
