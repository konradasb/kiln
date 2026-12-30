//! The connection to a disk server, and its handshake.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::Instant;

use kiln_disk_protocol::{Failure, KilnMessage, Pieces, ServerMessage, VERSION};
use kiln_image::ImageError;
use kiln_message_socket::{MessageError, MessageSocket, connect};
use rustix::fs::{Dev, FileType, OFlags, fcntl_getfl, fstat};

use crate::{ServerError, ServerSettings};

/// A connection to a disk server.
pub(crate) type Connection = MessageSocket<KilnMessage, ServerMessage>;

/// The identity of a file: its device number and its inode number.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FileIdentity(Dev, u64);

/// The content of `welcome`.
#[derive(Debug)]
pub(crate) struct Offered {
    /// The division of the disk into pieces.
    pub(crate) pieces: Pieces,
    /// The cache file.
    pub(crate) file: File,
    /// The identity of the cache file.
    pub(crate) identity: FileIdentity,
}

/// Connects to the server and waits until it has offered the image.
pub(crate) fn establish(settings: &ServerSettings) -> Result<(Connection, Offered), ServerError> {
    let started = Instant::now();
    let timeout = settings.timeout;
    let mut connection = greet(settings, |path| connect(path, timeout))?;
    let rest = timeout.saturating_sub(started.elapsed());
    connection
        .wait_within(rest)
        .map_err(MessageError::Connection)?;
    let offered = welcome(&mut connection)?.ok_or(ServerError::Silent { timeout })?;
    Ok((connection, offered))
}

/// Takes over a connection that a client has established with [`kiln_disk_protocol::greet`]. The
/// server must have answered already, because this function does not wait.
pub(crate) fn take_over(socket: OwnedFd) -> Result<(Connection, Offered), ServerError> {
    let is_non_blocking = fcntl_getfl(&socket).is_ok_and(|flags| flags.contains(OFlags::NONBLOCK));
    if !is_non_blocking {
        return Err(ServerError::NotGreeted);
    }
    let mut connection = Connection::new(socket);
    let offered = welcome(&mut connection)?.ok_or(ServerError::NotGreeted)?;
    Ok((connection, offered))
}

/// Returns whether a file is a directory.
pub(crate) fn is_directory(file: &OwnedFd) -> bool {
    fstat(file).is_ok_and(|status| FileType::from_raw_mode(status.st_mode).is_dir())
}

/// Connects to the server with `connect`, and sends `hello`.
pub(crate) fn greet(
    settings: &ServerSettings,
    connect: impl FnOnce(&Path) -> io::Result<OwnedFd>,
) -> Result<Connection, ServerError> {
    let socket = connect(&settings.socket).map_err(|source| ServerError::Connect {
        path: settings.socket.clone(),
        source,
    })?;
    let mut connection = Connection::new(socket);
    connection.queue(KilnMessage::hello(&settings.image));
    connection.flush()?;
    Ok(connection)
}

/// Returns the content of `welcome`, if it has arrived. After another error than that of the
/// connection, the server receives the reason.
pub(crate) fn welcome(connection: &mut Connection) -> Result<Option<Offered>, ServerError> {
    let Some((message, file)) = connection.receive()? else {
        return Ok(None);
    };
    offered_in(message, file)
        .map(Some)
        .inspect_err(|error| report(connection, error))
}

/// Returns the next message after `welcome`, if one has arrived.
pub(crate) fn next_message(
    connection: &mut Connection,
) -> Result<Option<ServerMessage>, ServerError> {
    match connection.receive()? {
        Some((_, Some(_))) => Err(ServerError::Rule("a file in a message without one")),
        received => Ok(received.map(|(message, _)| message)),
    }
}

/// Reports a failure to the server, if it is still connected.
pub(crate) fn report(connection: &mut Connection, error: &ServerError) {
    connection.queue(KilnMessage::Failed(Failure {
        message: error.to_string(),
    }));
    // A failure to send this message has no remedy.
    let _ = connection.flush();
}

/// Checks the first message of the server.
fn offered_in(message: ServerMessage, file: Option<File>) -> Result<Offered, ServerError> {
    let (disk_size, piece_size) = match message {
        ServerMessage::Welcome {
            version: VERSION,
            disk_bytes,
            piece_bytes,
        } => (disk_bytes, piece_bytes),
        ServerMessage::Welcome { .. } => {
            return Err(ServerError::Rule("the selected version was not offered"));
        }
        ServerMessage::Failed(Failure { message }) => return Err(ServerError::failed(&message)),
        _ => return Err(ServerError::Rule("the first message is not `welcome`")),
    };
    let pieces = Pieces::new(disk_size, piece_size)?;
    let file = file.ok_or(ServerError::Rule("`welcome` without a file"))?;
    let status = fstat(&file).map_err(|error| ImageError::Open(error.into()))?;
    Ok(Offered {
        pieces,
        file,
        identity: FileIdentity(status.st_dev, status.st_ino),
    })
}
