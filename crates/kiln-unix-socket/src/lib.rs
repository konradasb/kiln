//! Unix domain sockets with file descriptor passing.
//!
//! The API and the vsock device both listen on a Unix domain socket. The path must not exist before
//! the socket accepts connections, and only one process may use it. Clients of the API also pass
//! open files over their connection.
#![forbid(unsafe_code)]

mod blocking_reader;
mod guest_descriptors;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod macos;
mod messages;
mod own_descriptors;
mod passed_files;
mod peer;
mod socket_owner;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(not(target_os = "linux"))]
use macos as system;

use std::fs;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{mem, process, thread};

use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;
use rustix::net::{SocketAddrUnix, SocketType, bind, connect};
use thiserror::Error;

pub use blocking_reader::BlockingReader;
pub use guest_descriptors::GuestDescriptors;
pub use messages::{ReceivedMessage, receive_message};
pub use own_descriptors::duplicate_descriptor;
pub use passed_files::{
    MAX_PASSED_FILES, receive_with_available_files, receive_with_files, receive_with_files_now,
    send_with_files,
};
pub use peer::{end_connection, has_finished, has_hung_up, process_of_peer};
pub use socket_owner::SocketOwner;

/// Only the user of the Kiln process may connect. A client of the API can make Kiln open any file
/// that this user can open, and a guest trusts connections from its host.
const PERMISSIONS: rustix::fs::RawMode = 0o600;

/// The maximum wait for a socket that another process uses. It is the same as for disk images and
/// tap devices.
const PATIENCE: Duration = Duration::from_millis(500);

/// The interval between two attempts. Each one is a connection that a running process has to
/// accept.
const INTERVAL: Duration = Duration::from_millis(20);

/// The maximum number of temporary names for a new socket.
const MAX_NAMES: u32 = 16;

/// The behaviour of an operation on a socket that cannot complete at once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WhenBusy {
    /// The operation blocks the thread.
    Wait,
    /// The operation fails with [`ErrorKind::WouldBlock`].
    Fail,
}

/// Error while creating a listening socket.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ListenError {
    /// Another process uses the socket.
    #[error("another process is listening on {}", path.display())]
    InUse {
        /// The path of the socket.
        path: PathBuf,
    },
    /// A system call failed.
    #[error("cannot create the socket {}: {source}", path.display())]
    Refused {
        /// The path of the socket.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
}

/// The path of a socket, which is removed on drop. The socket itself remains usable.
#[derive(Debug)]
pub struct SocketPath(PathBuf);

/// A non-blocking socket without a path. Its creation in advance shortens [`Self::listen`].
#[derive(Debug)]
pub struct UnboundSocket(OwnedFd);

impl UnboundSocket {
    /// Creates a socket.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of open files.
    pub fn new() -> io::Result<Self> {
        Self::with_type(SocketType::STREAM)
    }

    /// Creates a socket of this type.
    fn with_type(kind: SocketType) -> io::Result<Self> {
        let socket = system::new_socket(kind, WhenBusy::Fail)?;
        system::limit_access_to_socket(&socket)?;
        Ok(Self(socket))
    }

    /// Binds the socket to a path, and listens on it. See [`listen`].
    ///
    /// # Errors
    ///
    /// Fails if another process keeps listening on the socket, or a system call fails.
    pub fn listen(self, path: &Path) -> Result<(UnixListener, SocketPath), ListenError> {
        let (socket, path) = self.listen_at(path)?;
        Ok((socket.into(), path))
    }

    /// Binds the socket to a path, and listens on it.
    fn listen_at(self, path: &Path) -> Result<(OwnedFd, SocketPath), ListenError> {
        let Self(socket) = self;
        let refused = |source| ListenError::Refused {
            path: path.to_owned(),
            source,
        };
        remove_abandoned(path)?;
        // The socket is created under a temporary name, because `bind` creates the file before the
        // socket listens. The permissions precede `listen`, so that no other user can connect in
        // between.
        let unfinished = bind_beside(&socket, path).map_err(|error| refused(error.into()))?;
        let finish = || {
            system::limit_access_to_file(&unfinished)?;
            // The kernel reduces the length of the queue to its own maximum.
            rustix::net::listen(&socket, i32::MAX)?;
            move_to_free_path(&unfinished, path)
        };
        if let Err(error) = finish() {
            fs::remove_file(&unfinished).map_err(refused)?;
            return Err(refused(error));
        }
        Ok((socket, SocketPath(path.to_owned())))
    }
}

/// Creates a non-blocking socket at a path, and listens on it.
///
/// When the path appears, the socket already accepts connections and has its final permissions. The
/// abandoned socket of a killed process is replaced. Any other existing file is an error.
///
/// If another process is listening on the socket, this waits for up to 500 ms. The kernel closes
/// the files of a killed process one after another, so a new process can find the socket still
/// open.
///
/// # Errors
///
/// Fails if another process keeps listening on the socket, or a system call fails.
pub fn listen(path: &Path) -> Result<(UnixListener, SocketPath), ListenError> {
    let socket = UnboundSocket::new().map_err(|source| ListenError::Refused {
        path: path.to_owned(),
        source,
    })?;
    socket.listen(path)
}

/// Creates a socket like [`listen`], but of the type `SOCK_SEQPACKET`, which preserves message
/// boundaries.
///
/// # Errors
///
/// Fails if another process keeps listening on the socket, or a system call fails. macOS does not
/// support this type.
pub fn listen_for_packets(path: &Path) -> Result<(OwnedFd, SocketPath), ListenError> {
    let socket = UnboundSocket::with_type(SocketType::SEQPACKET);
    let socket = socket.map_err(|source| ListenError::Refused {
        path: path.to_owned(),
        source,
    })?;
    socket.listen_at(path)
}

/// Connects to the stream socket at a path, and fails at once if the program has a full accept
/// queue. The connection is non-blocking.
///
/// # Errors
///
/// Fails if no program accepts the connection now. With a full accept queue, the kind of the error
/// is [`ErrorKind::WouldBlock`].
pub fn connect_now(path: &Path) -> io::Result<OwnedFd> {
    let socket = system::new_socket(SocketType::STREAM, WhenBusy::Fail)?;
    match connect(&socket, &SocketAddrUnix::new(path)?) {
        // macOS returns the same error for a full accept queue.
        Err(Errno::CONNREFUSED) if !is_abandoned(path)? => Err(ErrorKind::WouldBlock.into()),
        result => result.map(|()| socket).map_err(io::Error::from),
    }
}

/// Returns whether an operation on a non-blocking socket can succeed later.
#[must_use]
pub fn is_temporary(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}

/// Renames a file, but does not replace an existing one.
fn move_to_free_path(from: &Path, to: &Path) -> io::Result<()> {
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        // Some file systems, such as NFS, do not support the flag.
        Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => {
            fs::hard_link(from, to)?;
            fs::remove_file(from)
        }
        result => Ok(result?),
    }
}

/// Binds a socket to a temporary name for this path, and returns the name.
fn bind_beside(socket: &OwnedFd, path: &Path) -> Result<PathBuf, Errno> {
    let mut unfinished = path.with_added_extension(process::id().to_string());
    let mut attempts = 1..MAX_NAMES;
    loop {
        // The file can belong to a killed process with the same ID, which is common in containers.
        // It can also belong to a running process in another container, so it is not removed.
        match (bind_to(socket, &unfinished), attempts.next()) {
            (Err(Errno::ADDRINUSE), Some(attempt)) => {
                unfinished = path.with_added_extension(format!("{}-{attempt}", process::id()));
            }
            (result, _) => return result.map(|()| unfinished),
        }
    }
}

/// Binds a socket to a path. It does not accept connections yet.
fn bind_to(socket: &OwnedFd, path: &Path) -> Result<(), Errno> {
    bind(socket, &SocketAddrUnix::new(path)?)
}

/// Creates a Unix socket of the type `SOCK_SEQPACKET`, for a connection to a program that uses
/// [`listen_for_packets`].
///
/// # Errors
///
/// Fails if this process has reached its limit of open files. macOS does not support this type.
pub fn packet_socket(when_busy: WhenBusy) -> io::Result<OwnedFd> {
    Ok(system::new_socket(SocketType::SEQPACKET, when_busy)?)
}

/// Returns whether a passed file is a Unix socket of this type.
#[must_use]
pub fn is_unix_socket(file: impl AsFd, kind: SocketType) -> bool {
    system::is_unix_socket(file, kind)
}

/// Returns whether a passed socket accepts connections. macOS does not report this, so there the
/// result is also true for a socket without a connection.
#[must_use]
pub fn is_listening(socket: impl AsFd) -> bool {
    system::is_listening(socket)
}

impl SocketPath {
    /// Keeps the path. Another owner of the socket is then responsible for its removal.
    pub fn keep(self) {
        // This leaks only the memory of the path.
        mem::forget(self);
    }
}

impl Drop for SocketPath {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0) {
            log::warn!("cannot remove {}: {error}", self.0.display());
        }
    }
}

/// Removes the socket of a killed process. Waits for a short time if a process still uses it.
fn remove_abandoned(path: &Path) -> Result<(), ListenError> {
    let is_socket = fs::symlink_metadata(path).is_ok_and(|file| file.file_type().is_socket());
    if !is_socket {
        return Ok(());
    }
    let started = Instant::now();
    let removed = loop {
        let removed = match is_abandoned(path) {
            Ok(true) => remove_if_still_abandoned(path),
            Ok(false) => Err(ErrorKind::AddrInUse.into()),
            Err(error) => Err(error),
        };
        match removed {
            Err(error) if error.kind() == ErrorKind::AddrInUse && started.elapsed() < PATIENCE => {
                thread::sleep(INTERVAL);
            }
            removed => break removed,
        }
    };
    removed.map_err(|source| match source.kind() {
        ErrorKind::AddrInUse => ListenError::InUse {
            path: path.to_owned(),
        },
        _ => ListenError::Refused {
            path: path.to_owned(),
            source,
        },
    })
}

/// Removes an abandoned socket, unless another process has replaced it in the meantime.
///
/// Several processes can find the same abandoned socket. If each of them removed the path, one
/// could remove the new socket of another. Instead, only one process can move the socket away,
/// and it checks what it has moved.
fn remove_if_still_abandoned(path: &Path) -> io::Result<()> {
    // This name is no longer than the one in `listen`, since the kernel limits the length.
    let mut moved = path.as_os_str().to_owned();
    moved.push(format!("~{}", process::id()));
    let moved = Path::new(&moved);
    match fs::rename(path, moved) {
        // Another process has moved it. Whichever process first has a new socket keeps the path.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        result => result?,
    }
    let is_abandoned = is_abandoned(moved);
    if !matches!(is_abandoned, Ok(true)) {
        fs::hard_link(moved, path)?;
    }
    fs::remove_file(moved)?;
    if is_abandoned? {
        Ok(())
    } else {
        Err(ErrorKind::AddrInUse.into())
    }
}

/// Returns whether no process has a socket open, or the socket is gone. It does not wait for a
/// process that listens but accepts no connections. The type of the socket does not matter, because
/// both systems check first whether a process has it open.
///
/// # Errors
///
/// Fails if this process cannot create a socket for the check.
fn is_abandoned(path: &Path) -> io::Result<bool> {
    let socket = system::new_socket(system::TYPE_FOR_CHECK, WhenBusy::Fail)?;
    let connected = connect(&socket, &SocketAddrUnix::new(path)?);
    Ok(matches!(connected, Err(Errno::CONNREFUSED | Errno::NOENT)))
}

#[cfg(test)]
mod tests;
