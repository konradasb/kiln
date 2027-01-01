//! Connections to disk servers and to the back ends of vhost-user devices for a confined VM.
//!
//! The filter of the VM process does not allow `connect`, because it could not restrict the paths:
//! a guest that has taken over the process could then connect to every socket of the host's user.
//! The ring server connects instead. It accepts only the name of a socket in an open directory,
//! never a path. A VM process cannot open directories, so it can reach only sockets in the
//! directories that a client has passed to it. A guest may write to such a directory, for example
//! if it is also shared. The server therefore does not follow a symbolic link with the name.
//!
//! Disk servers have sockets of the type `SOCK_SEQPACKET`, which few other programs use. Back ends
//! have streams, like most programs. The server therefore connects to streams only for a VM to
//! which a client can add vhost-user devices.

use std::ffi::{CStr, OsStr};
use std::io::{self, ErrorKind, IoSlice};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kiln_unix_socket::{has_hung_up, is_unix_socket, receive_with_files};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{FileType, Mode, OFlags, fstat, openat};
use rustix::io::{Errno, retry_on_intr};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketType, sendmsg};

use super::super::ring_supply::send;
use super::Message;

/// The maximum time for an answer of the ring server, which does not wait for the disk server.
const PATIENCE: Duration = Duration::from_secs(1);

/// The size of a message with the result: zero, or the error number of Linux.
const RESULT_SIZE: usize = size_of::<i32>();

/// The result if `/proc` is missing.
const WITHOUT_PROC: i32 = Errno::OPNOTSUPP.raw_os_error();

/// The flags for a file that is not used itself. The filter of the server allows no others.
const ONLY_FOR_ITS_PATH: OFlags = OFlags::PATH.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// The name of a socket in a directory, followed by zeros.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SocketName([u8; Self::SIZE]);

impl SocketName {
    /// The size of the name with at least one zero, which is the limit of Linux for a socket.
    pub(crate) const SIZE: usize = 108;

    /// Returns the name, unless it is too long or not that of a directory entry.
    pub(crate) fn new(name: &OsStr) -> Option<Self> {
        let mut bytes = [0; Self::SIZE];
        bytes
            .get_mut(..name.len())?
            .copy_from_slice(name.as_bytes());
        let name = Self(bytes);
        name.as_path().is_some().then_some(name)
    }

    /// Returns the received name, which can be invalid.
    pub(super) fn from_bytes(bytes: [u8; Self::SIZE]) -> Self {
        Self(bytes)
    }

    /// Returns the name with the zeros.
    pub(super) fn as_bytes(&self) -> &[u8; Self::SIZE] {
        &self.0
    }

    /// Returns the name as a relative path. A name with a slash could leave the directory.
    fn as_path(&self) -> Option<&Path> {
        let name = CStr::from_bytes_until_nul(&self.0).ok()?.to_bytes();
        let is_entry = !name.is_empty() && !name.contains(&b'/');
        is_entry.then(|| Path::new(OsStr::from_bytes(name)))
    }
}

/// Requests a connection to the socket with this name from the ring server. `message` creates the
/// request for the type of the socket.
///
/// # Errors
///
/// Fails if no program accepts the connection now, if the name is that of a symbolic link, or if
/// the ring server has no `/proc`.
pub(crate) fn request(
    server: &OwnedFd,
    directory: BorrowedFd<'_>,
    name: &OsStr,
    message: impl FnOnce(SocketName) -> Message,
) -> io::Result<OwnedFd> {
    let name = SocketName::new(name).ok_or(ErrorKind::InvalidInput)?;
    let (answer, sender) = UnixStream::pair()?;
    send(server, message(name), &[sender.as_fd(), directory])?;
    // The server has the only other copy, so the end of the server ends the connection.
    drop(sender);
    let patience = Timespec::try_from(PATIENCE).map_err(io::Error::other)?;
    let mut files = [PollFd::new(&answer, PollFlags::IN)];
    if retry_on_intr(|| poll(&mut files, Some(&patience)))? == 0 {
        return Err(ErrorKind::TimedOut.into());
    }
    let mut result = [0; RESULT_SIZE];
    let mut sockets = Vec::new();
    if receive_with_files(&answer, &mut result, &mut sockets)? != RESULT_SIZE {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    match i32::from_ne_bytes(result) {
        0 => sockets.pop().ok_or(ErrorKind::InvalidData.into()),
        WITHOUT_PROC => Err(io::Error::new(
            ErrorKind::Unsupported,
            "a new connection of a running VM requires `/proc`",
        )),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}

/// Connects to a socket in a directory with the function `connect`, and sends the result to the VM.
/// The first file in `directory` is the directory.
///
/// On a busy host, the VM can have given up before the server handles its request. The server then
/// does not connect: the VM requests another connection, and a program that serves only one would
/// have ended after the first.
pub(super) fn answer(
    answer: &UnixStream,
    directory: &[OwnedFd],
    name: &SocketName,
    connect: fn(&Path) -> io::Result<OwnedFd>,
) {
    // A wait for an event of another file could block the server.
    let ([directory, ..], true) = (directory, is_unix_socket(answer, SocketType::STREAM)) else {
        log::debug!("the ring server ignores an invalid request for a connection");
        return;
    };
    if has_hung_up(answer) {
        log::debug!("a VM no longer waits for its connection");
        return;
    }
    let result = find(directory, name).and_then(|socket| connect_to(&socket, connect));
    let error = result.as_ref().err().map_or(0, |error| {
        error.raw_os_error().unwrap_or(Errno::INVAL.raw_os_error())
    });
    let socket = result.as_ref().ok().map(AsFd::as_fd);
    if let Err(error) = send_result(answer, error, socket.as_slice()) {
        log::debug!("cannot answer a request for a connection: {error}");
    }
}

/// Finds the socket with this name in a directory, without a connection to it. Fails if the name is
/// that of a symbolic link, which could lead to any other socket of the host.
fn find(directory: &OwnedFd, name: &SocketName) -> io::Result<OwnedFd> {
    let name = name.as_path().ok_or(ErrorKind::InvalidInput)?;
    let file = openat(directory, name, ONLY_FOR_ITS_PATH, Mode::empty())?;
    match FileType::from_raw_mode(fstat(&file)?.st_mode) {
        FileType::Socket => Ok(file),
        FileType::Symlink => Err(Errno::LOOP.into()),
        _ => Err(Errno::NOTSOCK.into()),
    }
}

/// Connects to a socket that was found. `connect` must not wait for a program with a full accept
/// queue.
///
/// Linux connects only to a path, but the name can belong to another file in the meantime. The
/// entry of the open file in `/proc` always leads to the file itself.
fn connect_to(socket: &OwnedFd, connect: fn(&Path) -> io::Result<OwnedFd>) -> io::Result<OwnedFd> {
    let path = PathBuf::from(format!("/proc/self/fd/{}", socket.as_raw_fd()));
    connect(&path).map_err(|error| match error.kind() {
        // The entry of an open file exists, unless the root of a jail has no `/proc`.
        ErrorKind::NotFound => Errno::OPNOTSUPP.into(),
        _ => error,
    })
}

/// Sends the result to a VM. The socket belongs to the VM, so the server does not wait for space in
/// it.
fn send_result(answer: &UnixStream, error: i32, sockets: &[BorrowedFd<'_>]) -> io::Result<()> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut messages = SendAncillaryBuffer::new(&mut space);
    if !sockets.is_empty() && !messages.push(SendAncillaryMessage::ScmRights(sockets)) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
    let bytes = error.to_ne_bytes();
    sendmsg(answer, &[IoSlice::new(&bytes)], &mut messages, flags)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;

    use kiln_test_files::TestDirectory;
    use kiln_unix_socket::connect_now;

    use super::*;

    /// Opens a directory as a client does.
    fn open(directory: &Path) -> OwnedFd {
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        rustix::fs::open(directory, flags, Mode::empty()).unwrap()
    }

    /// Returns whether a program has connected to a socket.
    fn has_connection(listener: &UnixListener) -> bool {
        listener.set_nonblocking(true).unwrap();
        listener.accept().is_ok()
    }

    #[test]
    fn only_a_socket_is_found() {
        let directory = TestDirectory::new("found-socket");
        let _listener = UnixListener::bind(directory.join("socket")).unwrap();
        fs::write(directory.join("file"), "").unwrap();
        fs::create_dir(directory.join("directory")).unwrap();
        symlink("socket", directory.join("link")).unwrap();
        let opened = open(&directory);
        let find = |name: &str| find(&opened, &SocketName::new(name.as_ref()).unwrap());
        find("socket").unwrap();
        for (name, expected) in [
            ("link", Errno::LOOP),
            ("file", Errno::NOTSOCK),
            ("directory", Errno::NOTSOCK),
            ("..", Errno::NOTSOCK),
            ("missing", Errno::NOENT),
        ] {
            let error = find(name).unwrap_err();
            assert_eq!(
                error.raw_os_error(),
                Some(expected.raw_os_error()),
                "{name}"
            );
        }
    }

    /// The guest can replace the name between the two steps.
    #[test]
    fn a_later_link_does_not_redirect_a_connection() {
        let directory = TestDirectory::new("replaced-socket");
        let found = UnixListener::bind(directory.join("socket")).unwrap();
        let other = UnixListener::bind(directory.join("other")).unwrap();
        symlink("other", directory.join("link")).unwrap();
        let name = SocketName::new("socket".as_ref()).unwrap();
        let socket = find(&open(&directory), &name).unwrap();
        fs::rename(directory.join("link"), directory.join("socket")).unwrap();
        connect_to(&socket, connect_now).unwrap();
        assert!(has_connection(&found));
        assert!(!has_connection(&other));
    }
}
