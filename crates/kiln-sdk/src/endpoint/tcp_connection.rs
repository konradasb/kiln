//! TCP connections with a deadline and a cancellation.
//!
//! The standard library supports a timeout for a new connection, but no cancellation. An address
//! without a host would otherwise block a client for about two minutes. The lookup of a name
//! supports neither, and takes many seconds if the name server does not answer.

use std::io::{self, ErrorKind, Read};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::thread;

use rustix::event::PollFlags;
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketType, connect};

use crate::timed_stream::{Limits, TimedStream, is_cancellation};

/// Connects to a host and a port, such as `gateway.example:7443`. The stream is in non-blocking
/// mode.
pub(super) fn connect_to_host(address: &str, limits: &Limits) -> io::Result<TcpStream> {
    // Only a name needs a lookup.
    if let Ok(address) = address.parse() {
        return connect_to(address, limits);
    }
    let address = address.to_owned();
    let lookup = move || Ok(address.to_socket_addrs()?.collect());
    connect_to_any(&look_up(lookup, limits)?, limits, connect_to)
}

/// Performs a lookup in a thread. The thread of an abandoned lookup ends when the system gives up.
fn look_up(
    lookup: impl FnOnce() -> io::Result<Vec<SocketAddr>> + Send + 'static,
    limits: &Limits,
) -> io::Result<Vec<SocketAddr>> {
    let (end, end_of_thread) = UnixStream::pair()?;
    end.set_nonblocking(true)?;
    let thread = thread::Builder::new().name("kiln-lookup".to_owned());
    let thread = thread.spawn(move || {
        let _end = end_of_thread;
        lookup()
    })?;
    // This read returns when the thread closes its end.
    let _ = TimedStream::new(end, limits.clone()).read(&mut [0])?;
    let panicked = |_| io::Error::other("the thread of the lookup has panicked");
    thread.join().map_err(panicked)?
}

/// Connects to the first address that accepts the connection. An address that does not answer
/// leaves enough time for the others.
fn connect_to_any<Connection>(
    addresses: &[SocketAddr],
    limits: &Limits,
    connect: impl Fn(SocketAddr, &Limits) -> io::Result<Connection>,
) -> io::Result<Connection> {
    let mut last_error = io::Error::new(ErrorKind::NotFound, "the host has no address");
    let counts = (1..=addresses.len()).rev();
    for (address, count) in addresses.iter().zip(counts) {
        match connect(*address, &limits.of_first_attempt(count)) {
            Err(error) if !is_cancellation(&error) => last_error = error,
            result => return result,
        }
    }
    Err(last_error)
}

/// Connects to an address. The stream is in non-blocking mode.
fn connect_to(address: SocketAddr, limits: &Limits) -> io::Result<TcpStream> {
    let socket = new_socket(match address {
        SocketAddr::V4(_) => AddressFamily::INET,
        SocketAddr::V6(_) => AddressFamily::INET6,
    })?;
    match connect(&socket, &address) {
        Ok(()) | Err(Errno::INPROGRESS | Errno::INTR) => {}
        Err(error) => return Err(error.into()),
    }
    let stream = TcpStream::from(socket);
    loop {
        // The wait may end early.
        limits.wait(&stream, PollFlags::OUT)?;
        if let Some(error) = stream.take_error()? {
            return Err(error);
        }
        match stream.peer_addr() {
            Ok(_) => return Ok(stream),
            Err(error) if error.kind() == ErrorKind::NotConnected => {}
            Err(error) => return Err(error),
        }
    }
}

/// Creates a TCP socket in non-blocking mode. A child process that inherited the socket would keep
/// the connection open after a cancellation, so the socket is close-on-exec from the start.
#[cfg(target_os = "linux")]
fn new_socket(family: AddressFamily) -> io::Result<OwnedFd> {
    use rustix::net::{SocketFlags, socket_with};

    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    Ok(socket_with(family, SocketType::STREAM, flags, None)?)
}

/// Creates a TCP socket in non-blocking mode. This system cannot create a socket that is
/// close-on-exec from the start.
#[cfg(not(target_os = "linux"))]
fn new_socket(family: AddressFamily) -> io::Result<OwnedFd> {
    use rustix::io::{FdFlags, fcntl_setfd, ioctl_fionbio};
    use rustix::net::socket;

    let socket = socket(family, SocketType::STREAM, None)?;
    fcntl_setfd(&socket, FdFlags::CLOEXEC)?;
    ioctl_fionbio(&socket, true)?;
    Ok(socket)
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::Arc;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_host_is_found_by_its_name_or_address() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        for host in ["localhost", "127.0.0.1"] {
            let stream = connect_to_host(&format!("{host}:{port}"), &Limits::default()).unwrap();
            assert_eq!(stream.peer_addr().unwrap().port(), port);
        }
    }

    /// For example, the network of the client can drop all IPv6 packets.
    #[test]
    fn an_address_without_an_answer_leaves_time_for_the_next_one() {
        let addresses = [1, 2].map(|port| SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let limits = Limits::until(Some(Instant::now() + Duration::from_millis(200)));
        let connect = |address: SocketAddr, limits: &Limits| {
            let (silent, _peer) = UnixStream::pair()?;
            if address.port() == 1 {
                limits.wait(&silent, PollFlags::IN)?;
            }
            assert!(limits.deadline > Some(Instant::now()));
            Ok(address)
        };
        let connected = connect_to_any(&addresses, &limits, connect).unwrap();
        assert_eq!(connected, addresses[1]);
    }

    #[test]
    fn a_lookup_without_an_answer_has_the_limits_of_the_client() {
        let (cancelled, cancel) = UnixStream::pair().unwrap();
        drop(cancel);
        let deadline = Limits::until(Some(Instant::now() + Duration::from_millis(20)));
        let cancellation = Limits {
            deadline: None,
            cancellation: Some(Arc::new(cancelled.into())),
        };
        for (limits, is_cancelled) in [(deadline, false), (cancellation, true)] {
            // The name server answers only after the end of the test.
            let (answer, question) = channel::<()>();
            let lookup = move || {
                let _ = question.recv();
                Ok(Vec::new())
            };
            let error = look_up(lookup, &limits).unwrap_err();
            assert_eq!(is_cancellation(&error), is_cancelled, "{error}");
            assert_eq!(error.kind() == ErrorKind::TimedOut, !is_cancelled);
            drop(answer);
        }
    }
}
