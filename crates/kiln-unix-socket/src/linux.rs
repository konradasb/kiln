//! Sockets of Linux.
#![expect(clippy::unnecessary_wraps, reason = "the functions of macOS can fail")]

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;

use rustix::event::PollFlags;
use rustix::fs::{Mode, OFlags, fchmod};
use rustix::io::Errno;
use rustix::net::sockopt::{socket_acceptconn, socket_domain, socket_peercred, socket_type};
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, socket_with};
use rustix::process::{Pid, Uid};

use crate::peer::has_event;
use crate::{PERMISSIONS, WhenBusy};

/// A closed connection causes an error instead of `SIGPIPE`.
pub(crate) const SEND_FLAGS: SendFlags = SendFlags::NOSIGNAL;

/// Programs that this process starts at the same time do not inherit the received files.
pub(crate) const RECEIVE_FLAGS: RecvFlags = RecvFlags::CMSG_CLOEXEC;

/// The type of a socket that checks whether a process has another one open.
pub(crate) const TYPE_FOR_CHECK: SocketType = SocketType::STREAM;

/// The mode of a directory that is open only for the search of its entries.
pub(crate) const SEARCH: OFlags = OFlags::PATH;

/// Returns whether the other program will send no more data.
pub(crate) fn has_finished(stream: &UnixStream) -> bool {
    has_event(stream, PollFlags::RDHUP, PollFlags::RDHUP)
}

/// Returns whether both directions are closed.
pub(crate) fn has_hung_up(stream: &UnixStream) -> bool {
    has_event(stream, PollFlags::HUP, PollFlags::HUP)
}

/// Does nothing, because a `read` of this system waits reliably.
pub(crate) fn wait_for_data(_stream: &UnixStream) -> io::Result<()> {
    Ok(())
}

/// Creates a Unix socket of this type with one system call.
pub(crate) fn new_socket(kind: SocketType, when_busy: WhenBusy) -> Result<OwnedFd, Errno> {
    let flags = match when_busy {
        WhenBusy::Wait => SocketFlags::CLOEXEC,
        WhenBusy::Fail => SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
    };
    socket_with(AddressFamily::UNIX, kind, flags, None)
}

/// Sets the permissions of the file that `bind` creates later. The umask does not extend them.
pub(crate) fn limit_access_to_socket(socket: &OwnedFd) -> Result<(), Errno> {
    fchmod(socket, Mode::from_raw_mode(PERMISSIONS))
}

/// Does nothing, because the file already has the permissions of its socket.
pub(crate) fn limit_access_to_file(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Does nothing, because [`RECEIVE_FLAGS`] have this effect.
pub(crate) fn close_on_exec(_files: &[OwnedFd]) -> Result<(), Errno> {
    Ok(())
}

/// Returns whether a file is a Unix socket of this type.
pub(crate) fn is_unix_socket(file: impl AsFd, kind: SocketType) -> bool {
    socket_type(&file) == Ok(kind) && socket_domain(&file) == Ok(AddressFamily::UNIX)
}

/// Returns whether a socket accepts connections.
pub(crate) fn is_listening(socket: impl AsFd) -> bool {
    socket_acceptconn(socket) == Ok(true)
}

/// Returns the process of the other end.
pub(crate) fn process_of_peer(stream: &UnixStream) -> Option<Pid> {
    Some(socket_peercred(stream).ok()?.pid)
}

/// Returns the user of the process at the other end, when it began to listen.
pub(crate) fn user_of_peer(stream: &UnixStream) -> Option<Uid> {
    Some(socket_peercred(stream).ok()?.uid)
}

/// Duplicates a file descriptor of this process.
pub(crate) fn duplicate_descriptor(number: u32) -> io::Result<OwnedFd> {
    use rustix::process::{PidfdFlags, PidfdGetfdFlags, getpid, pidfd_getfd, pidfd_open};

    let number = i32::try_from(number).map_err(|_| io::ErrorKind::InvalidInput)?;
    // Creating a `BorrowedFd` from a number requires `unsafe`. Here, the kernel validates the
    // number.
    let this_process = pidfd_open(getpid(), PidfdFlags::empty())?;
    Ok(pidfd_getfd(this_process, number, PidfdGetfdFlags::empty())?)
}
