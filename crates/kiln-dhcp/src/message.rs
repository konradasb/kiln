//! DHCP messages (RFC 2131), with the options that a client needs (RFC 2132).

use std::net::Ipv4Addr;

use crate::Lease;

/// The size of the fields before the options.
const FIXED_SIZE: usize = 236;

/// The bytes between the fixed fields and the options.
const COOKIE: [u8; 4] = [99, 130, 83, 99];

/// The minimum size of a message. Some clients drop shorter ones, because the size was fixed in the
/// earlier protocol BOOTP.
const MIN_SIZE: usize = 300;

/// The operation "request" in the first byte.
const REQUEST: u8 = 1;

/// The operation "reply" in the first byte.
const REPLY: u8 = 2;

/// The hardware type "Ethernet" and the size of its addresses.
const ETHERNET: [u8; 2] = [1, 6];

/// The lease time "forever". The guest does not renew the lease.
const FOREVER: [u8; 4] = [0xff; 4];

/// The option numbers.
mod option {
    /// Padding, without a size.
    pub(super) const PADDING: u8 = 0;
    /// The subnet mask.
    pub(super) const SUBNET_MASK: u8 = 1;
    /// The gateway.
    pub(super) const ROUTER: u8 = 3;
    /// The name server.
    pub(super) const NAME_SERVER: u8 = 6;
    /// The address that the client requests.
    pub(super) const WANTED_ADDRESS: u8 = 50;
    /// The lease time in seconds.
    pub(super) const LEASE_TIME: u8 = 51;
    /// The kind of the message.
    pub(super) const KIND: u8 = 53;
    /// The address of the server.
    pub(super) const SERVER: u8 = 54;
    /// The end of the options, without a size.
    pub(super) const END: u8 = 255;
}

/// The kinds of messages from a client that can require a response.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RequestKind {
    /// The client looks for servers.
    Discover,
    /// The client accepts an offer, or confirms an address from an earlier lease.
    Request,
    /// The client has an address, and asks for the other settings.
    Inform,
}

/// The kinds of messages to a client.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResponseKind {
    /// Offers the lease.
    Offer,
    /// Grants the lease.
    Acknowledgment,
    /// Contains the settings without an address.
    Settings,
    /// Refuses the requested address.
    Refusal,
}

/// A message from a client.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Request {
    /// The kind.
    pub(crate) kind: RequestKind,
    /// The server that the client has chosen.
    pub(crate) server: Option<Ipv4Addr>,
    /// The address in the option for a requested address.
    requested: Option<Ipv4Addr>,
    /// The current address of the client, or zero.
    current: Ipv4Addr,
    /// The number of the exchange, which the response repeats.
    exchange: [u8; 4],
    /// The flags, which the response repeats.
    flags: [u8; 2],
    /// The hardware address of the client, which the response repeats. Only the first six bytes are
    /// used with Ethernet.
    hardware_address: [u8; 16],
}

impl Request {
    /// Parses a message. Returns `None` if it is invalid or needs no response.
    pub(crate) fn parse(message: &[u8]) -> Option<Self> {
        let (fixed, rest) = message.split_first_chunk::<FIXED_SIZE>()?;
        let options = rest.strip_prefix(&COOKIE)?;
        if fixed[0] != REQUEST || fixed[1..3] != ETHERNET {
            return None;
        }
        let (mut kind, mut server, mut requested) = (None, None, None);
        for (number, content) in Options(options) {
            let address = || content.first_chunk::<4>().copied().map(Ipv4Addr::from);
            match number {
                option::KIND => kind = content.first().copied(),
                option::SERVER => server = address(),
                option::WANTED_ADDRESS => requested = address(),
                _ => {}
            }
        }
        Some(Self {
            kind: match kind? {
                1 => RequestKind::Discover,
                3 => RequestKind::Request,
                8 => RequestKind::Inform,
                _ => return None,
            },
            server,
            requested,
            current: Ipv4Addr::from(*fixed.get(12..)?.first_chunk::<4>()?),
            exchange: *fixed.get(4..)?.first_chunk()?,
            flags: *fixed.get(10..)?.first_chunk()?,
            hardware_address: *fixed.get(28..)?.first_chunk()?,
        })
    }

    /// Returns the address that the client wants to use.
    pub(crate) fn wanted_address(&self) -> Ipv4Addr {
        self.requested.unwrap_or(self.current)
    }

    /// Returns the response with the settings of a lease.
    pub(crate) fn response(&self, kind: ResponseKind, lease: &Lease) -> Vec<u8> {
        let (number, has_address) = match kind {
            ResponseKind::Offer => (2, true),
            ResponseKind::Acknowledgment => (5, true),
            ResponseKind::Settings => (5, false),
            ResponseKind::Refusal => (6, false),
        };
        let mut message = Vec::with_capacity(MIN_SIZE);
        message.push(REPLY);
        message.extend(ETHERNET);
        message.push(0);
        message.extend(self.exchange);
        message.extend([0; 2]);
        message.extend(self.flags);
        let current = if kind == ResponseKind::Settings {
            self.current
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        message.extend(current.octets());
        let address = if has_address {
            lease.address
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        message.extend(address.octets());
        // The addresses of a boot server and of a relay.
        message.extend([0; 8]);
        message.extend(self.hardware_address);
        // The names of a boot server and of a boot file.
        message.resize(FIXED_SIZE, 0);
        message.extend(COOKIE);

        message.extend([option::KIND, 1, number]);
        let mut add = |number, content: [u8; 4]| {
            message.extend([number, 4]);
            message.extend(content);
        };
        add(option::SERVER, lease.gateway.octets());
        if has_address {
            add(option::LEASE_TIME, FOREVER);
        }
        if kind != ResponseKind::Refusal {
            let host_bits = u32::BITS.saturating_sub(lease.prefix.into());
            let mask = u32::MAX.checked_shl(host_bits).unwrap_or(0);
            add(option::SUBNET_MASK, mask.to_be_bytes());
            add(option::ROUTER, lease.gateway.octets());
            add(option::NAME_SERVER, lease.gateway.octets());
        }
        message.push(option::END);
        // The rest is padding.
        message.resize(MIN_SIZE.max(message.len()), option::PADDING);
        message
    }
}

/// The options of a message. The iterator ends at the first invalid one.
struct Options<'message>(&'message [u8]);

impl<'message> Iterator for Options<'message> {
    type Item = (u8, &'message [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match *self.0 {
                [option::PADDING, ref rest @ ..] => self.0 = rest,
                [] | [_] | [option::END, ..] => return None,
                [number, size, ref rest @ ..] => {
                    let (content, rest) = rest.split_at_checked(size.into())?;
                    self.0 = rest;
                    return Some((number, content));
                }
            }
        }
    }
}
