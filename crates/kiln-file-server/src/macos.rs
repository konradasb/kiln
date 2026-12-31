//! Files and processes of macOS, and their translation to the numbers of a guest with Linux.
//!
//! The server refers to the files of a guest by descriptors, by names in an open directory, or
//! both. Every name is a single component, and `O_NOFOLLOW` or `AT_SYMLINK_NOFOLLOW` accompanies
//! each of them, so no name leads out of a directory. This system has no `openat2` and no `O_PATH`.

mod allocation;
mod file_reference;
mod identity;
mod listings;
mod numbers;
mod process;
#[expect(
    unsafe_code,
    reason = "no safe library provides these system calls correctly"
)]
mod system_calls;

use std::ffi::CStr;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, XattrFlags, chmodat, fchmod, fcntl_fullfsync, fcntl_getfl,
    fcntl_setfl, fsetxattr, fstat, fsync, ftruncate, mkfifoat, openat,
};
use rustix::io::{Errno, write};
use rustix::net::sockopt::{set_socket_recv_buffer_size, set_socket_send_buffer_size};

pub(crate) use allocation::allocate;
pub(crate) use file_reference::FileReference;
pub(crate) use identity::{identity_at, identity_of, identity_of_directory};
pub(crate) use listings::{Listings, MAX_STREAMS as MAX_LISTING_DESCRIPTORS};
pub(crate) use numbers::{
    device_for_guest, device_of, error_for_guest, links_of, mode_for_guest, mode_from_guest,
    open_flags_for_guest, open_flags_from_guest, rename_flags_from_guest,
};
pub(crate) use process::{
    Barrier, MAX_DESCRIPTORS, confine, confine_starter, raise_open_file_limit,
};

/// The error for a missing extended attribute.
pub(crate) const NO_ATTRIBUTE: Errno = Errno::NOATTR;

/// Whether two different names in a directory can be the same entry. By default, APFS ignores the
/// case and the Unicode normalization of names.
pub(crate) const HAS_EQUAL_NAMES: bool = true;

/// Whether each write to a file with `O_SYNC` or `O_DSYNC` reaches the drive. It only reaches the
/// volatile cache of the drive here.
pub(crate) const HAS_DURABLE_WRITES: bool = false;

/// Whether the system can disconnect a socket that is in a message, but in no process. The kernel
/// looks for unreachable sockets whenever a process closes a Unix socket while any message on the
/// host contains a file. It also regards sockets as unreachable that a process has yet to receive.
/// The sender must therefore keep its descriptor until then.
pub(crate) const LOSES_PASSED_SOCKETS: bool = true;

/// The size of the send and the receive buffer of a connection. The default of 8 KiB would split a
/// request of 1 MiB into more than a hundred parts.
const SOCKET_BUFFER_SIZE: usize = 1 << 20;

/// Whether a file keeps its set-user-ID and its set-group-ID bit when root writes to it.
pub(crate) const ROOT_KEEPS_PRIVILEGES: bool = true;

/// The bits of a mode that give a program the privileges of its owner or its group.
const PRIVILEGE_BITS: Mode = Mode::SUID.union(Mode::SGID);

/// Returns the two ends of a connection to a server.
pub(crate) fn connection() -> io::Result<(UnixStream, UnixStream)> {
    let ends = UnixStream::pair()?;
    for end in [&ends.0, &ends.1] {
        set_socket_send_buffer_size(end, SOCKET_BUFFER_SIZE)?;
        set_socket_recv_buffer_size(end, SOCKET_BUFFER_SIZE)?;
    }
    Ok(ends)
}

/// Returns whether the other end of a socket is closed.
pub(crate) fn is_closed(socket: &UnixStream) -> bool {
    kiln_unix_socket::has_hung_up(socket)
}

/// Returns that no flags of this system open a file without access to its content.
pub(crate) const fn is_only_reference(_flags: OFlags) -> bool {
    false
}

/// Appends to a file with a single system call, so that no content of other writers is lost.
/// Returns the number of written bytes.
pub(crate) fn append(file: &OwnedFd, content: &[u8], _offset: u64) -> Result<usize, Errno> {
    // The flag can stay set, because `pwrite` ignores it on this system.
    let flags = fcntl_getfl(file)?;
    if !flags.contains(OFlags::APPEND) {
        fcntl_setfl(file, flags | OFlags::APPEND)?;
    }
    write(file, content)
}

/// Makes the content of a file durable.
pub(crate) fn synchronize_data(file: &OwnedFd) -> Result<(), Errno> {
    synchronize(file)
}

/// Makes a file durable, or the entries of a directory. `fsync` of this system leaves the data in
/// the volatile cache of the drive, unlike that of Linux. Some file systems support nothing else.
pub(crate) fn synchronize(file: &OwnedFd) -> Result<(), Errno> {
    match fcntl_fullfsync(file) {
        Err(Errno::NOTSUP | Errno::OPNOTSUPP | Errno::NODEV | Errno::INVAL | Errno::NOTTY) => {
            fsync(file)
        }
        result => result,
    }
}

/// Makes all changes in the file system of a directory durable.
pub(crate) fn synchronize_file_system(directory: &OwnedFd) -> Result<(), Errno> {
    system_calls::synchronize_volume(directory)
}

/// Sets the size of a file. Like Linux, but unlike `ftruncate` of this system, this removes the
/// set-user-ID and the set-group-ID bit.
pub(crate) fn truncate(file: &OwnedFd, size: u64) -> Result<(), Errno> {
    revoke_privileges(file)?;
    ftruncate(file, size)
}

/// Removes the set-user-ID and the set-group-ID bit of a file.
pub(crate) fn revoke_privileges(file: &OwnedFd) -> Result<(), Errno> {
    let mode = Mode::from_raw_mode(fstat(file)?.st_mode);
    if mode.intersects(PRIVILEGE_BITS) {
        fchmod(file, mode.difference(PRIVILEGE_BITS))?;
    }
    Ok(())
}

/// Sets the sticky bit of a new directory if `mode` has it, and the set-group-ID bit if its parent
/// has it. `mkdir` of this system does neither.
pub(crate) fn set_special_bits(
    parent: &FileReference,
    name: &CStr,
    mode: Mode,
) -> Result<(), Errno> {
    let inherited = Mode::from_raw_mode(parent.attributes()?.st_mode).intersection(Mode::SGID);
    let special = mode.intersection(Mode::SVTX).union(inherited);
    if special.is_empty() {
        return Ok(());
    }
    let set = |mode| {
        chmodat(
            parent.as_directory()?,
            name,
            mode,
            AtFlags::SYMLINK_NOFOLLOW,
        )
    };
    set_with_group(mode.difference(PRIVILEGE_BITS).union(special), set)
}

/// Calls `set` with a mode for a directory. If the user is not in the group of the directory, the
/// set-group-ID bit is ignored as on Linux.
fn set_with_group(mode: Mode, set: impl Fn(Mode) -> Result<(), Errno>) -> Result<(), Errno> {
    match set(mode) {
        Err(Errno::PERM) if mode.contains(Mode::SGID) => set(mode.difference(Mode::SGID)),
        result => result,
    }
}

/// Sets the permissions of an open file. If the user is not in the group of a directory, the
/// set-group-ID bit is ignored as on Linux.
pub(crate) fn set_mode(file: &OwnedFd, mode: Mode) -> Result<(), Errno> {
    set_with_group(mode, |mode| fchmod(file, mode))
}

/// Creates a file that is neither a directory nor a symbolic link.
///
/// # Errors
///
/// Fails for a whiteout of an overlay file system, which only root can create on this system, and
/// for a socket, which no system call creates without binding it.
pub(crate) fn make_node(
    directory: &OwnedFd,
    name: &CStr,
    kind: FileType,
    mode: Mode,
) -> Result<(), Errno> {
    match kind {
        FileType::RegularFile => {
            let new = OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            openat(directory, name, new | OFlags::WRONLY, mode).map(drop)
        }
        FileType::Fifo => mkfifoat(directory, name, mode),
        _ => Err(Errno::PERM),
    }
}

/// Sets an extended attribute. `flags` are those of the guest.
pub(crate) fn set_attribute(
    file: &OwnedFd,
    name: &CStr,
    value: &[u8],
    flags: u32,
) -> Result<(), Errno> {
    /// The attribute must not exist.
    const CREATE: u32 = 1;
    /// The attribute must exist.
    const REPLACE: u32 = 2;

    let flags = match flags {
        0 => XattrFlags::empty(),
        CREATE => XattrFlags::CREATE,
        REPLACE => XattrFlags::REPLACE,
        _ => return Err(Errno::INVAL),
    };
    fsetxattr(file, name, value, flags)
}
