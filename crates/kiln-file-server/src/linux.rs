//! Files and processes of Linux, whose numbers are also those of the guest.
//!
//! Most functions are a single system call, and the conversions between the numbers of the guest
//! and those of the host do nothing.
#![expect(
    clippy::unnecessary_wraps,
    reason = "the functions of macOS can fail where these cannot"
)]

mod file_reference;
mod identity;
mod listings;
mod numbers;
mod process;

use std::ffi::CStr;
use std::io::{self, IoSlice};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{
    FallocateFlags, FileType, Mode, OFlags, XattrFlags, fallocate, fchmod, fdatasync, fsetxattr,
    fsync, ftruncate, mknodat, syncfs,
};
use rustix::io::{Errno, ReadWriteFlags, pwritev2, retry_on_intr};

pub(crate) use file_reference::FileReference;
pub(crate) use identity::{identity_at, identity_of, identity_of_directory};
pub(crate) use listings::Listings;
pub(crate) use numbers::{
    device_for_guest, device_of, error_for_guest, links_of, mode_for_guest, mode_from_guest,
    open_flags_for_guest, open_flags_from_guest, rename_flags_from_guest,
};
pub(crate) use process::{
    Barrier, MAX_DESCRIPTORS, confine, confine_starter, raise_open_file_limit,
};

/// The error for a missing extended attribute.
pub(crate) const NO_ATTRIBUTE: Errno = Errno::NODATA;

/// Whether two different names in a directory can be the same entry. Some file systems of Linux
/// also ignore case, but only in directories with a special attribute.
pub(crate) const HAS_EQUAL_NAMES: bool = false;

/// Whether each write to a file with `O_SYNC` or `O_DSYNC` reaches the drive.
pub(crate) const HAS_DURABLE_WRITES: bool = true;

/// Whether the system can disconnect a socket that is in a message, but in no process.
pub(crate) const LOSES_PASSED_SOCKETS: bool = false;

/// Returns the two ends of a connection to a server.
pub(crate) fn connection() -> io::Result<(UnixStream, UnixStream)> {
    UnixStream::pair()
}

/// Returns whether the other end of a socket is closed.
pub(crate) fn is_closed(socket: &UnixStream) -> bool {
    // The host reports a closed connection without being asked for it.
    let mut socket = [PollFd::new(socket, PollFlags::empty())];
    // A signal can interrupt the call although it does not wait.
    let result = retry_on_intr(|| poll(&mut socket, Some(&Timespec::default())));
    result.is_err() || socket[0].revents().contains(PollFlags::HUP)
}

/// Returns whether a file that was opened with these flags gives no access to its content.
pub(crate) const fn is_only_reference(flags: OFlags) -> bool {
    flags.contains(OFlags::PATH)
}

/// Appends to a file with a single system call, so that no content of other writers is lost.
/// Returns the number of written bytes.
pub(crate) fn append(file: &OwnedFd, content: &[u8], offset: u64) -> Result<usize, Errno> {
    let content = [IoSlice::new(content)];
    pwritev2(file, &content, offset, ReadWriteFlags::APPEND)
}

/// Makes the content of a file durable.
pub(crate) fn synchronize_data(file: &OwnedFd) -> Result<(), Errno> {
    fdatasync(file)
}

/// Makes a file durable, or the entries of a directory.
pub(crate) fn synchronize(file: &OwnedFd) -> Result<(), Errno> {
    fsync(file)
}

/// Makes all changes in the file system of a directory durable.
pub(crate) fn synchronize_file_system(directory: &OwnedFd) -> Result<(), Errno> {
    syncfs(directory)
}

/// Whether a file keeps its set-user-ID and its set-group-ID bit when root writes to it. Linux
/// removes them, because the server has no `CAP_FSETID`.
pub(crate) const ROOT_KEEPS_PRIVILEGES: bool = false;

/// The number of descriptors that the listings use in addition to the open directories.
pub(crate) const MAX_LISTING_DESCRIPTORS: usize = 0;

/// Removes the set-user-ID and the set-group-ID bit of a file, which Linux does itself.
#[expect(clippy::unnecessary_wraps, reason = "the function can fail on macOS")]
pub(crate) const fn revoke_privileges(_file: &OwnedFd) -> Result<(), Errno> {
    Ok(())
}

/// Sets the bits of a new directory that `mkdir` ignores on other systems.
#[expect(clippy::unnecessary_wraps, reason = "the function can fail on macOS")]
pub(crate) const fn set_special_bits(
    _parent: &FileReference,
    _name: &CStr,
    _mode: Mode,
) -> Result<(), Errno> {
    Ok(())
}

/// Sets the size of a file.
pub(crate) fn truncate(file: &OwnedFd, size: u64) -> Result<(), Errno> {
    ftruncate(file, size)
}

/// Executes `fallocate` of the guest. `mode` contains its flags.
pub(crate) fn allocate(file: &OwnedFd, mode: u32, offset: u64, size: u64) -> Result<(), Errno> {
    fallocate(file, FallocateFlags::from_bits_retain(mode), offset, size)
}

/// Sets the permissions of an open file.
pub(crate) fn set_mode(file: &OwnedFd, mode: Mode) -> Result<(), Errno> {
    fchmod(file, mode)
}

/// Creates a file that is neither a directory nor a symbolic link. A character device is a
/// whiteout.
pub(crate) fn make_node(
    directory: &OwnedFd,
    name: &CStr,
    kind: FileType,
    mode: Mode,
) -> Result<(), Errno> {
    mknodat(directory, name, kind, mode, 0)
}

/// Sets an extended attribute. `flags` are those of the guest.
pub(crate) fn set_attribute(
    file: &OwnedFd,
    name: &CStr,
    value: &[u8],
    flags: u32,
) -> Result<(), Errno> {
    fsetxattr(file, name, value, XattrFlags::from_bits_retain(flags))
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use libc::{SIGUSR1, c_int, c_void, siginfo_t};
    use vmm_sys_util::signal::{Killable, register_signal_handler};

    use super::*;

    /// A signal handler without effect.
    extern "C" fn ignore(_signal: c_int, _info: *mut siginfo_t, _context: *mut c_void) {}

    #[test]
    fn a_signal_does_not_look_like_the_exit_of_the_server() {
        register_signal_handler(SIGUSR1, ignore).unwrap();
        let (socket, _server) = connection().unwrap();
        let looking = thread::spawn(move || {
            let end = Instant::now() + Duration::from_millis(200);
            while Instant::now() < end {
                assert!(!is_closed(&socket));
            }
        });
        while !looking.is_finished() {
            looking.kill(SIGUSR1).unwrap();
        }
        looking.join().unwrap();
    }
}
