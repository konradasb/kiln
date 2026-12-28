//! The connection of one client to a server in the guest.
//!
//! Each direction ends on its own, as with a direct connection. An error of one side becomes a
//! reset of the other side, so that neither takes incomplete data for complete.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::thread;
use std::time::Duration;

use kiln_sdk::{AgentError, GuestAgent, GuestConnection};
use rustix::net::sockopt::set_socket_linger;
use thiserror::Error;

/// The number of bytes that are moved at once, which is the maximum size of a message of the agent.
const PIECE_SIZE: usize = 64 << 10;

/// The side that has ended a transfer early.
#[derive(Debug, Error)]
enum TransferError {
    /// The source.
    #[error("cannot read: {0}")]
    Source(#[source] io::Error),
    /// The destination.
    #[error("cannot write: {0}")]
    Destination(#[source] io::Error),
}

/// Connects a client to a port of the guest, and transfers data until both sides have sent
/// everything. Fails only if there is no connection to the guest.
pub(super) fn serve(client: &TcpStream, agent: &GuestAgent, port: u16) -> Result<(), AgentError> {
    let guest = agent.connect(port).inspect_err(|_| reset(client))?;
    // Resets are ordinary, and both sides learn of them.
    if let Err(error) = transfer(client, &guest) {
        log::debug!("a connection to port {port} of the guest ended early: {error}");
        let _ = guest.abort();
        reset(client);
    }
    Ok(())
}

/// Transfers data in both directions.
fn transfer(client: &TcpStream, guest: &GuestConnection) -> Result<(), TransferError> {
    // The server has already combined small writes, if it wants to.
    let _ = client.set_nodelay(true);
    // On macOS, the mode of the listener applies to the client.
    client
        .set_nonblocking(false)
        .map_err(TransferError::Source)?;
    thread::scope(|scope| {
        let input = thread::Builder::new().spawn_scoped(scope, || send_input(client, guest));
        let result = input
            .map_err(TransferError::Source)
            .and_then(|_| receive_output(guest, client));
        if result.is_err() {
            // The other thread may be waiting for either side.
            let _ = guest.abort();
            let _ = client.shutdown(Shutdown::Read);
        }
        result
    })
}

/// Transfers the data of the client. The thread for the other direction reports errors.
fn send_input(client: &TcpStream, guest: &GuestConnection) {
    let _ = match copy(client, guest) {
        Ok(()) => guest.shutdown(Shutdown::Write),
        Err(TransferError::Source(_)) => guest.abort(),
        // The agent has sent the reason, which must still be received.
        Err(TransferError::Destination(_)) => Ok(()),
    };
}

/// Transfers the data of the server.
fn receive_output(guest: &GuestConnection, client: &TcpStream) -> Result<(), TransferError> {
    copy(guest, client)?;
    // The client may have left already.
    let _ = client.shutdown(Shutdown::Write);
    Ok(())
}

/// Copies data until its end.
fn copy(mut source: impl Read, mut destination: impl Write) -> Result<(), TransferError> {
    let mut piece = vec![0; PIECE_SIZE];
    loop {
        let size = match source.read(&mut piece) {
            Ok(0) => return Ok(()),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            result => result.map_err(TransferError::Source)?,
        };
        let content = piece.get(..size).unwrap_or_default();
        destination
            .write_all(content)
            .map_err(TransferError::Destination)?;
    }
}

/// Makes the end of a connection a reset, which the client cannot take for the end of the data.
fn reset(client: &TcpStream) {
    let _ = set_socket_linger(client, Some(Duration::ZERO));
}
