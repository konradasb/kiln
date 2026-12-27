//! Selection of the name server for the guest.

use std::fs;
use std::net::Ipv4Addr;

/// The files that list name servers. `systemd-resolved` itself listens only on the loopback
/// interface. The second file lists its upstream servers.
const FILES: [&str; 2] = ["/etc/resolv.conf", "/run/systemd/resolve/resolv.conf"];

/// Returns the first name server of the host that is not on its loopback interface.
#[must_use]
pub fn host_name_server() -> Option<Ipv4Addr> {
    let mut texts = FILES
        .iter()
        .filter_map(|file| fs::read_to_string(file).ok());
    texts.find_map(|text| first_reachable(&text))
}

/// Returns the first IPv4 name server in the text of a file that is not on the loopback interface.
fn first_reachable(text: &str) -> Option<Ipv4Addr> {
    let mut servers = text.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let is_server = words.next() == Some("nameserver");
        words.next().filter(|_| is_server)?.parse().ok()
    });
    servers.find(|address: &Ipv4Addr| !address.is_loopback() && !address.is_unspecified())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_that_only_the_host_can_reach_is_passed_over() {
        let first = |text| first_reachable(text).map(|address| address.to_string());
        assert_eq!(first("nameserver 127.0.0.53\noptions edns0"), None);
        assert_eq!(
            first("# nameserver 10.0.0.1\nnameserver\nnameserver ::1"),
            None
        );
        let text = "search a.b\nnameserver fe80::1\nnameserver 0.0.0.0\n\
                    nameserver\t10.0.0.2 \nnameserver 10.0.0.3";
        assert_eq!(first(text).unwrap(), "10.0.0.2");
    }
}
