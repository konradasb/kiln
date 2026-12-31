//! The DHCP server for the guest.

use std::net::Ipv4Addr;

use arbitrary::{Arbitrary, Unstructured};
use kiln_dhcp::{Lease, MAX_FRAME_SIZE};

/// The lease of the guest.
pub(crate) const LEASE: Lease = Lease {
    address: Ipv4Addr::new(198, 18, 0, 2),
    prefix: 30,
    gateway: Ipv4Addr::new(198, 18, 0, 1),
};

/// The size of the headers of Ethernet, IPv4 and UDP.
const HEADERS: usize = 42;

/// The size of each response.
const RESPONSE_SIZE: usize = HEADERS + 300;

/// A frame from the guest.
#[derive(Arbitrary, Debug)]
pub(crate) struct Sent<'data> {
    /// The kind of the message.
    kind: u8,
    /// The current address of the client, if it has one.
    current: Option<[u8; 4]>,
    /// The options after the kind.
    options: &'data [u8],
    /// The bytes to change, each with its position.
    changes: Vec<(u16, u8)>,
}

impl Sent<'_> {
    /// Returns the bytes of the frame.
    pub(crate) fn bytes(self) -> Vec<u8> {
        let mut frame = vec![0; HEADERS + 236];
        frame[..6].fill(0xff);
        frame[12..15].copy_from_slice(&[8, 0, 0x45]);
        frame[23] = 17;
        frame[34..38].copy_from_slice(&[0, 68, 0, 67]);
        frame[HEADERS..HEADERS + 3].copy_from_slice(&[1, 1, 6]);
        let current = self.current.unwrap_or_default();
        frame[HEADERS + 12..HEADERS + 16].copy_from_slice(&current);
        frame.extend([99, 130, 83, 99, 53, 1, self.kind]);
        frame.extend(self.options);
        frame.truncate(MAX_FRAME_SIZE);
        let size = u16::try_from(frame.len() - 34).unwrap_or(u16::MAX);
        frame[38..40].copy_from_slice(&size.to_be_bytes());
        for (at, value) in self.changes {
            if let Some(byte) = frame.get_mut(usize::from(at)) {
                *byte = value;
            }
        }
        frame
    }
}

/// Passes one frame to the server, and checks the response.
pub fn dhcp(data: &[u8]) {
    let mut input = Unstructured::new(data);
    let Ok(sent) = Sent::arbitrary(&mut input) else {
        return;
    };
    if let Some(response) = LEASE.response_to(&sent.bytes()) {
        assert_eq!(response.len(), RESPONSE_SIZE);
        // The guest never gets another address.
        let address = &response[HEADERS + 16..HEADERS + 20];
        assert!(address == LEASE.address.octets() || address == [0; 4]);
    }
}
