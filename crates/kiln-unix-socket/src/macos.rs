//! Sockets of macOS.

use std::fs::{Permissions, set_permissions};
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;

use nix::libc::O_SEARCH;
use nix::sys::socket::getsockopt;
use nix::sys::socket::sockopt::{LocalPeerCred, LocalPeerPid};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Mode, OFlags, open};
use rustix::io::{Errno, FdFlags, fcntl_setfd, ioctl_fionbio};
use rustix::net::sockopt::{set_socket_nosigpipe, socket_type};
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketType, getpeername, getsockname, socket,
};

use rustix::process::{Pid, Uid};

use crate::peer::has_event;
use crate::{PERMISSIONS, WhenBusy};

/// No flags are necessary, because each socket has the option `SO_NOSIGPIPE`.
pub(crate) const SEND_FLAGS: SendFlags = SendFlags::empty();

/// This system has no flag that closes the received files on `exec`.
pub(crate) const RECEIVE_FLAGS: RecvFlags = RecvFlags::empty();

/// The type of a socket that checks whether a process has another one open. No socket of Kiln has
/// this type, so the connection to an open one fails with `EPROTOTYPE`. A connection of the same
/// type would fail with `ECONNREFUSED` if the accept queue is full, as if no process existed.
pub(crate) const TYPE_FOR_CHECK: SocketType = SocketType::DGRAM;

/// The mode of a directory that is open only for the search of its entries.
pub(crate) const SEARCH: OFlags = OFlags::from_bits_retain(O_SEARCH.cast_unsigned());

/// Returns whether the other program will send no more data. This system reports the end of the
/// requested direction as `POLLHUP`.
pub(crate) fn has_finished(stream: &UnixStream) -> bool {
    has_event(stream, PollFlags::IN, PollFlags::HUP)
}

/// Returns whether both directions are closed.
pub(crate) fn has_hung_up(stream: &UnixStream) -> bool {
    has_finished(stream) && has_event(stream, PollFlags::OUT, PollFlags::HUP)
}

/// Waits until a socket has data or has ended, or until its read timeout.
pub(crate) fn wait_for_data(stream: &UnixStream) -> io::Result<()> {
    // `poll` refuses a timeout of more than 24 days, which is equivalent to none.
    let timeout = stream.read_timeout()?;
    let timeout = timeout.filter(|timeout| i32::try_from(timeout.as_millis()).is_ok());
    let timeout = timeout.and_then(|timeout| Timespec::try_from(timeout).ok());
    match poll(&mut [PollFd::new(stream, PollFlags::IN)], timeout.as_ref())? {
        0 => Err(ErrorKind::WouldBlock.into()),
        _ => Ok(()),
    }
}

/// Creates a Unix socket of this type.
pub(crate) fn new_socket(kind: SocketType, when_busy: WhenBusy) -> Result<OwnedFd, Errno> {
    let socket = socket(AddressFamily::UNIX, kind, None)?;
    fcntl_setfd(&socket, FdFlags::CLOEXEC)?;
    set_socket_nosigpipe(&socket, true)?;
    ioctl_fionbio(&socket, when_busy == WhenBusy::Fail)?;
    Ok(socket)
}

#[expect(clippy::unnecessary_wraps, reason = "the call of Linux can fail")]
/// Does nothing, because this system ignores the permissions of a socket without a file.
pub(crate) fn limit_access_to_socket(_socket: &OwnedFd) -> Result<(), Errno> {
    Ok(())
}

/// Sets the permissions of the file of a socket.
pub(crate) fn limit_access_to_file(path: &Path) -> io::Result<()> {
    set_permissions(path, Permissions::from_mode(PERMISSIONS.into()))
}

/// Closes received files in programs that this process starts.
pub(crate) fn close_on_exec(files: &[OwnedFd]) -> Result<(), Errno> {
    files
        .iter()
        .try_for_each(|file| fcntl_setfd(file, FdFlags::CLOEXEC))
}

/// Returns whether a file is a Unix socket of this type.
pub(crate) fn is_unix_socket(file: impl AsFd, kind: SocketType) -> bool {
    let is_unix = |file: &_| {
        getsockname(file).is_ok_and(|address| address.address_family() == AddressFamily::UNIX)
    };
    socket_type(&file) == Ok(kind) && is_unix(&file)
}

/// Returns whether a socket has no connection. This system does not report whether it also accepts
/// connections.
pub(crate) fn is_listening(socket: impl AsFd) -> bool {
    getpeername(socket).is_err()
}

/// Returns the process of the other end.
pub(crate) fn process_of_peer(stream: &UnixStream) -> Option<Pid> {
    Pid::from_raw(getsockopt(stream, LocalPeerPid).ok()?)
}

/// Returns the user of the process at the other end, when it began to listen.
pub(crate) fn user_of_peer(stream: &UnixStream) -> Option<Uid> {
    Some(Uid::from_raw(getsockopt(stream, LocalPeerCred).ok()?.uid()))
}

/// Duplicates a file descriptor of this process.
pub(crate) fn duplicate_descriptor(number: u32) -> io::Result<OwnedFd> {
    // Creating a `BorrowedFd` from a number requires `unsafe`. Here, the kernel validates the
    // number. An open of this path duplicates the descriptor, unless the request exceeds its mode.
    let path = format!("/dev/fd/{number}");
    let open_as = |mode| open(&path, mode | OFlags::CLOEXEC, Mode::empty());
    let file = open_as(OFlags::RDWR)
        .or_else(|_| open_as(OFlags::RDONLY))
        .or_else(|_| open_as(OFlags::WRONLY))?;
    Ok(file)
}
