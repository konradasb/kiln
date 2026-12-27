//! The connection to a disk server, and its handshake.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::Instant;

use kiln_disk_protocol::{Failure, KilnMessage, Pieces, ServerMessage, VERSION};
use kiln_image::ImageError;
use kiln_message_socket::{MessageError, MessageSocket, connect};
use rustix::event::{PollFd, Timespec, poll};
use rustix::fs::fstat;
use rustix::io::Errno;

use crate::{ServerError, ServerSettings};

/// A connection to a disk server.
pub(crate) type Connection = MessageSocket<KilnMessage, ServerMessage>;

/// The identity of a file: its device number and its inode number.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FileIdentity(u64, u64);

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
    let mut connection = greet(settings, |path| connect(path, settings.timeout))?;
    loop {
        if let Some(offered) = welcome(&mut connection)? {
            return Ok((connection, offered));
        }
        let rest = settings.timeout.saturating_sub(started.elapsed());
        if rest.is_zero() {
            return Err(ServerError::Silent {
                timeout: settings.timeout,
            });
        }
        let mut files = [PollFd::new(&connection, connection.awaited())];
        // A timeout that exceeds the maximum of Linux is treated as none.
        match poll(&mut files, Timespec::try_from(rest).ok().as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(MessageError::Connection(error.into()).into()),
        }
    }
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
    connection.queue(KilnMessage::Hello {
        versions: vec![VERSION],
        image: settings.image.clone(),
    });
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
