//! TCP options for connections that can be idle for hours, such as a stream of events.

use std::io;
use std::os::fd::AsFd;
use std::time::Duration;

use rustix::net::sockopt;

/// The idle time after which the kernel sends the first keepalive probe.
const KEEPALIVE_TIME: Duration = Duration::from_mins(1);

/// The time between two keepalive probes.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);

/// The number of unanswered probes after which the connection is closed.
const KEEPALIVE_COUNT: u32 = 6;

/// Sets the options of a connection, or of a listener whose connections inherit them.
///
/// Keepalive probes detect a peer that has disappeared without closing the connection, after two
/// minutes. Nagle's algorithm is off, because each write is a complete message.
///
/// # Errors
///
/// Fails if `socket` is not a TCP socket.
pub fn set_tcp_options(socket: impl AsFd) -> io::Result<()> {
    let socket = socket.as_fd();
    sockopt::set_socket_keepalive(socket, true)?;
    sockopt::set_tcp_keepidle(socket, KEEPALIVE_TIME)?;
    sockopt::set_tcp_keepintvl(socket, KEEPALIVE_INTERVAL)?;
    sockopt::set_tcp_keepcnt(socket, KEEPALIVE_COUNT)?;
    sockopt::set_tcp_nodelay(socket, true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn a_lost_peer_is_detected_after_two_minutes() {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        set_tcp_options(&socket).unwrap();
        assert!(sockopt::socket_keepalive(&socket).unwrap());
        let idle = sockopt::tcp_keepidle(&socket).unwrap();
        let interval = sockopt::tcp_keepintvl(&socket).unwrap();
        let count = sockopt::tcp_keepcnt(&socket).unwrap();
        assert_eq!(idle + interval * count, Duration::from_mins(2));
        assert!(sockopt::tcp_nodelay(&socket).unwrap());
    }
}
