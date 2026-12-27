//! DHCP server for a single guest, without state.
//!
//! In a network that Kiln creates, the address of the guest is always the same. The server therefore
//! computes each response from the request alone. It has no leases to store, so it works in a
//! restored VM and in each child of a fork without any preparation.
//!
//! The network card passes the broadcast frames of the guest to [`Lease::response_to`]. The host has
//! no DHCP server and no open port. `message` contains the DHCP format, and `frame` the headers of
//! the lower layers.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod frame;
mod message;

use std::net::Ipv4Addr;

use message::{Request, RequestKind, ResponseKind};

/// The maximum size of a frame with a request, including the Ethernet header. Requests are not
/// fragmented.
pub const MAX_FRAME_SIZE: usize = 1514;

/// The network configuration that the guest receives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lease {
    /// The address of the guest.
    pub address: Ipv4Addr,
    /// The number of network bits in the address.
    pub prefix: u8,
    /// The gateway, which is also the name server. The guest sees it as the DHCP server.
    pub gateway: Ipv4Addr,
}

impl Lease {
    /// Returns whether a frame can contain a request. `start` contains the first bytes of the
    /// frame. A client that has no address yet sends requests to all machines.
    #[must_use]
    pub fn is_candidate(start: &[u8]) -> bool {
        start.starts_with(&frame::BROADCAST)
    }

    /// Returns the frame that responds to a frame of the guest. Returns `None` if the frame is not
    /// a request that this server has to answer.
    #[must_use]
    pub fn response_to(&self, frame: &[u8]) -> Option<Vec<u8>> {
        let request = Request::parse(frame::request_in(frame)?)?;
        let kind = self.decide(&request)?;
        frame::with_response(self.gateway, &request.response(kind, self))
    }

    /// Returns the kind of the response, or `None` if the request needs no response.
    fn decide(&self, request: &Request) -> Option<ResponseKind> {
        match request.kind {
            RequestKind::Discover => Some(ResponseKind::Offer),
            RequestKind::Inform => Some(ResponseKind::Settings),
            // The client has chosen the offer of another server.
            RequestKind::Request if request.server.is_some_and(|it| it != self.gateway) => None,
            RequestKind::Request if request.wanted_address() == self.address => {
                Some(ResponseKind::Acknowledgment)
            }
            // The client remembers an address of another network. The refusal makes it ask for a new
            // one immediately.
            RequestKind::Request => Some(ResponseKind::Refusal),
        }
    }
}

#[cfg(test)]
mod tests;
