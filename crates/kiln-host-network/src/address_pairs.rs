//! The choice of the addresses of a veth pair, which are unique on the host.
//!
//! The index of the host interface leads to a pair that is almost always unused. Indices grow with
//! each interface of the host, and pairs repeat after 65,535 of them, so a VM can still use the
//! pair then. Linux accepts the same address on two interfaces, and sends the packets for the new
//! VM to the old one. The caller therefore reserves the pair, and the search continues after a pair
//! that is in use.

use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;

/// The first address of 198.18.0.0/15, the range that Kiln uses. It is reserved for benchmarks of
/// network devices, so no real network should use it.
pub(crate) const FIRST_ADDRESS: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 0);

/// The prefix length of this range.
pub(crate) const PREFIX: u8 = 15;

/// The number of address pairs in this range for veth pairs. The first pair of the range is that of
/// guest and gateway.
const PAIRS: u32 = (1 << (31 - PREFIX)) - 1;

/// The addresses of a veth pair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AddressPair {
    /// The address of the host end, which is also the first address of the network.
    pub(crate) host: Ipv4Addr,
    /// The address of the end in the namespace, at which the host reaches the guest.
    pub(crate) own: Ipv4Addr,
}

/// Reserves an unused pair for the host interface with this index. `reserve` returns whether the
/// pair was unused, and reserves it in this case.
///
/// # Errors
///
/// Fails if `reserve` fails, or if all pairs are in use.
pub(crate) fn reserve_unused(
    host_end: u32,
    mut reserve: impl FnMut(AddressPair) -> io::Result<bool>,
) -> io::Result<AddressPair> {
    for attempt in 0..PAIRS {
        let pair = pair(host_end % PAIRS + attempt);
        if reserve(pair)? {
            return Ok(pair);
        }
    }
    Err(ErrorKind::AddrInUse.into())
}

/// Returns the pair with this number. Numbers from [`PAIRS`] on lead to the first pairs again.
fn pair(number: u32) -> AddressPair {
    let first = FIRST_ADDRESS.to_bits() + 2 * (1 + number % PAIRS);
    AddressPair {
        host: Ipv4Addr::from_bits(first),
        own: Ipv4Addr::from_bits(first + 1),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::HostNetwork;

    /// Reserves a pair on a host where the addresses in `used` are in use.
    fn reserve(host_end: u32, used: &mut BTreeSet<Ipv4Addr>) -> io::Result<AddressPair> {
        reserve_unused(host_end, |pair| Ok(used.insert(pair.host)))
    }

    #[test]
    fn a_pair_stays_within_the_addresses_of_kiln_and_out_of_the_guests() {
        let number = |address: Ipv4Addr| address.to_bits() - FIRST_ADDRESS.to_bits();
        for index in [0, 1, 2, 65_534, 65_535, 65_536, u32::MAX] {
            let AddressPair { host, own } = reserve(index, &mut BTreeSet::new()).unwrap();
            assert_eq!(number(own), number(host) + 1);
            assert_eq!(number(host) % 2, 0);
            assert_eq!(HostNetwork::host_for(own), host);
            assert!((2..1 << 17).contains(&number(host)), "{index}: {host}");
        }
        let pair = reserve(7, &mut BTreeSet::new()).unwrap();
        assert_eq!(pair.own, Ipv4Addr::new(198, 18, 0, 17));
    }

    #[test]
    fn a_pair_in_use_is_skipped() {
        let mut used = BTreeSet::new();
        let pairs = [7, 7 + PAIRS, 8, 7].map(|index| reserve(index, &mut used).unwrap().own);
        let expected = [17, 19, 21, 23].map(|last| Ipv4Addr::new(198, 18, 0, last));
        assert_eq!(pairs, expected);
        // The search continues at the start of the range.
        let last = reserve(PAIRS - 1, &mut used).unwrap();
        assert_eq!(last.own, Ipv4Addr::new(198, 19, 255, 255));
        let first = reserve(PAIRS - 1, &mut used).unwrap();
        assert_eq!(first.own, Ipv4Addr::new(198, 18, 0, 3));
    }

    #[test]
    fn the_search_ends_if_all_pairs_are_in_use() {
        let mut used = BTreeSet::new();
        for index in 0..PAIRS {
            reserve(index, &mut used).unwrap();
        }
        let error = reserve(5, &mut used).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AddrInUse);
        // Another error ends the search at once.
        let mut attempts = 0;
        let refused = reserve_unused(5, |_| {
            attempts += 1;
            Err(ErrorKind::PermissionDenied.into())
        });
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(attempts, 1);
    }
}
