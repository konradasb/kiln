//! The socket and the confinement of the exporter on macOS.

use std::io;
use std::os::unix::net::UnixDatagram;

use kiln_confinement::{Confinement, ThreadKind};
use rustix::net::sockopt::{set_socket_recv_buffer_size, set_socket_send_buffer_size};

use super::Side;
use crate::endpoint::Endpoint;

/// The size of the buffers of the socket, which is similar to that of Linux. macOS gives a datagram
/// socket 4 KiB, which is less than the largest span.
const BUFFER_SIZE: usize = 256 << 10;

/// Returns the sides of the senders and of the exporter. macOS has no sockets of the type
/// `SOCK_SEQPACKET`. Datagrams have the same boundaries, but a process that waits for one does not
/// learn that all senders have closed their ends. A pipe reports this.
pub(super) fn connect() -> io::Result<(Side, Side)> {
    let (sender, receiver) = UnixDatagram::pair()?;
    for socket in [&sender, &receiver] {
        socket.set_nonblocking(true)?;
        set_socket_send_buffer_size(socket, BUFFER_SIZE)?;
        set_socket_recv_buffer_size(socket, BUFFER_SIZE)?;
    }
    let (reader, writer) = io::pipe()?;
    let side = |socket: UnixDatagram, presence| Side {
        socket: socket.into(),
        presence: Some(presence),
    };
    Ok((side(sender, writer.into()), side(receiver, reader.into())))
}

/// Does nothing. On macOS, tools such as `ps` show the name of the program, and no name of a
/// process.
pub(super) fn set_name() {}

/// Limits this process to connections with the collector.
pub(super) fn confine(endpoint: &Endpoint) -> io::Result<()> {
    let confinement = Confinement::new(ThreadKind::TraceExporter)?;
    let confinement = match endpoint {
        Endpoint::Http { port, .. } => confinement.allow_connections(*port)?,
        Endpoint::Socket(path) => confinement.allow_host_socket(path)?,
        // The file is open already.
        Endpoint::File(_) => confinement,
    };
    Ok(confinement.apply()?)
}
