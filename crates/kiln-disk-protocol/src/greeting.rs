//! The greeting of a disk server on behalf of a VM.
//!
//! The process of a running VM has one thread for all of its clients, which must not wait for a disk
//! server. The client that adds a disk to the VM therefore connects to the server and waits for the
//! answer. It leaves the answer in the socket, and passes the socket to the VM.

use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_message_socket::{MessageSocket, connect};

use crate::{KilnMessage, ServerMessage};

/// Connects to the disk server that listens at a path, and requests the image with this name.
/// Returns the socket once the server has answered. The answer is unread, and can be a failure.
///
/// # Errors
///
/// Fails if no server listens at the path, or if it does not answer within `timeout`.
pub fn greet(path: &Path, image: &str, timeout: Duration) -> io::Result<OwnedFd> {
    let started = Instant::now();
    let mut connection = MessageSocket::<KilnMessage, ServerMessage>::new(connect(path, timeout)?);
    connection.queue(KilnMessage::hello(image));
    connection.flush().map_err(io::Error::other)?;
    if !connection.wait_within(timeout.saturating_sub(started.elapsed()))? {
        let detail = format!("the server did not answer within {timeout:?}");
        return Err(io::Error::new(ErrorKind::TimedOut, detail));
    }
    let socket = connection.socket();
    drop(connection);
    // The connection had the only other reference.
    Arc::try_unwrap(socket).or_else(|socket| socket.try_clone())
}
