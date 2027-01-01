//! The limit of tracked connections for each guest.
//!
//! Linux tracks each connection that it translates, and refuses new ones for all programs of the
//! host once its table is full. One guest may therefore use only a part of the table. The namespace
//! of the guest enforces the limit, so that the host never sees the other connections.
//!
//! The namespace cannot count the entries of the host. It remembers each connection for as long as
//! the host tracks it instead, according to the default timeouts of Linux. A limit on open
//! connections would not suffice, because Linux also tracks a closed one for 2 minutes.

use std::time::Duration;

/// The setting with the size of the connection table, which is the same for all network namespaces.
#[cfg(target_os = "linux")]
pub(crate) const TABLE_SIZE: &str = "/proc/sys/net/netfilter/nf_conntrack_max";

/// The size of the table on a host with more than 4 GiB of memory.
const USUAL_TABLE_SIZE: u32 = 262_144;

/// The part of the table that a guest may use, as a divisor. With the usual size, a guest can have
/// 32,768 connections, or open 270 short ones per second. Seven guests at their limit still leave
/// an eighth of the table to the host.
const PARTS: u32 = 8;

/// The smallest limit, for hosts with a small table. Fewer connections do not suffice for common
/// programs, such as package managers and browsers.
const MINIMUM: u32 = 1024;

/// A minute.
const MINUTE: Duration = Duration::from_secs(60);

/// The kinds of connections that Linux tracks for different times.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FlowTime {
    /// A TCP connection that one side has closed.
    Ending,
    /// A TCP connection without an answer.
    NewTcp,
    /// UDP packets without an answer.
    NewUdp,
    /// UDP packets in both directions.
    Udp,
    /// ICMP messages, such as those of `ping`.
    Icmp,
    /// All others: open TCP connections, and other protocols.
    Other,
}

/// The time for which Linux tracks a TCP connection that one side has closed.
pub(crate) const TIME_AFTER_END: Duration = MINUTE.saturating_mul(2);

/// The time for which Linux tracks a connection after its last packet. The first kind that applies
/// to a packet counts.
pub(crate) const FLOW_TIMES: [(FlowTime, Duration); 6] = [
    (FlowTime::Ending, TIME_AFTER_END),
    (FlowTime::NewTcp, MINUTE.saturating_mul(5)),
    (FlowTime::NewUdp, Duration::from_secs(30)),
    (FlowTime::Udp, MINUTE.saturating_mul(2)),
    (FlowTime::Icmp, Duration::from_secs(30)),
    (FlowTime::Other, MINUTE.saturating_mul(5 * 24 * 60)),
];

/// Returns the limit for a guest. `table_size` is the text of the setting, if it can be read.
pub(crate) fn flow_limit(table_size: Option<&str>) -> u32 {
    let size = table_size.and_then(|text| text.trim().parse().ok());
    // Zero stands for a table without a limit.
    let size = size.filter(|size| *size > 0).unwrap_or(USUAL_TABLE_SIZE);
    (size / PARTS).max(MINIMUM)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guest_receives_a_part_of_the_table() {
        assert_eq!(flow_limit(Some("262144\n")), 32_768);
        assert_eq!(flow_limit(Some("1048576\n")), 131_072);
        // Small, unlimited, unreadable and invalid.
        assert_eq!(flow_limit(Some("4096\n")), 1024);
        for unknown in [Some("0\n"), None, Some("-1\n")] {
            assert_eq!(flow_limit(unknown), 32_768, "{unknown:?}");
        }
    }

    #[test]
    fn a_flow_that_ends_takes_precedence_over_its_protocol() {
        let kinds = FLOW_TIMES.map(|(kind, _)| kind);
        assert_eq!(kinds[0], FlowTime::Ending);
        assert_eq!(kinds[5], FlowTime::Other);
        let time_of = |wanted| {
            FLOW_TIMES
                .iter()
                .find(|(kind, _)| *kind == wanted)
                .unwrap()
                .1
        };
        assert!(time_of(FlowTime::NewUdp) < time_of(FlowTime::Udp));
    }
}
