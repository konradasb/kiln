//! The parts of this crate that depend on the system calls of macOS. The module `linux` provides
//! the same names.

mod alarm;
mod kill_timer;
mod passed_file;
mod placement;

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use kiln_hypervisor_framework::HypervisorFramework;
use nix::errno::Errno;
use nix::sys::select::{FD_SETSIZE, FdSet, select};
use rustix::fs::{Mode, OFlags, openat};
use rustix::net::sockopt::{set_socket_recv_buffer_size, set_socket_send_buffer_size};
use rustix::net::{AddressFamily, getsockname};
use rustix::termios::ttyname;

pub(crate) use alarm::{alarm_at, time_since_boot};
pub(crate) use kill_timer::KillTimer;
pub(crate) use passed_file::type_and_size;
pub(crate) use placement::Placement;

use crate::machine::HostFeature;

/// The hypervisor of this system.
pub(crate) type HostHypervisor = HypervisorFramework;

/// Whether a process can create a VM only after the end of its previous one.
/// Hypervisor.framework has this limit.
pub(crate) const HAS_ONE_VM_PER_PROCESS: bool = true;

/// Whether the hypervisor saves the interrupt controller in a private format, instead of its
/// registers.
pub(crate) const HAS_OPAQUE_INTERRUPT_STATE: bool = true;

/// The features that this system lacks. Most of them depend on facilities of Linux.
pub(crate) const MISSING_FEATURES: &[HostFeature] = &[
    HostFeature::HostNetworks,
    HostFeature::NetworkSockets,
    HostFeature::VhostUserDevices,
    HostFeature::HostDevices,
    HostFeature::DiskServers,
    HostFeature::DirectIo,
    HostFeature::ReservedHugePages,
    HostFeature::MemoryServers,
];

/// The size of the buffers of a Unix socket that transfers the contents of a VM. Larger buffers are
/// not faster.
const TRANSFER_BUFFER_SIZE: usize = 256 << 10;

/// Enlarges the buffers of a Unix socket for large amounts of data. macOS gives them 8 KiB, which
/// limits a transfer to a tenth of the possible speed. TCP adjusts its buffers itself, unless a
/// program sets their size.
///
/// # Errors
///
/// Fails if the file is not a socket, or if the host refuses the size.
pub(crate) fn prepare_for_transfer(socket: impl AsFd) -> io::Result<()> {
    if getsockname(&socket)?.address_family() == AddressFamily::UNIX {
        set_socket_send_buffer_size(&socket, TRANSFER_BUFFER_SIZE)?;
        set_socket_recv_buffer_size(&socket, TRANSFER_BUFFER_SIZE)?;
    }
    Ok(())
}

/// `O_RESOLVE_BENEATH`: no part of the path can lead out of the directory.
const RESOLVE_BENEATH: OFlags = OFlags::from_bits_retain(0x1000);

/// Fails, because files that bypass the page cache require Linux.
///
/// # Errors
///
/// Always.
pub(crate) fn flags_without_page_cache() -> io::Result<OFlags> {
    let detail = "files that bypass the page cache require Linux";
    Err(io::Error::new(ErrorKind::Unsupported, detail))
}

/// Opens a file in a directory. No symbolic link in the path can lead out of the directory.
pub(crate) fn open_beneath(
    directory: impl AsFd,
    name: &Path,
    flags: OFlags,
) -> io::Result<OwnedFd> {
    let flags = flags | RESOLVE_BENEATH;
    Ok(openat(directory, name, flags, Mode::empty())?)
}

/// Returns false, because this system has no such files.
pub(crate) fn is_only_a_path(_flags: OFlags) -> bool {
    false
}

/// Waits until one of these files has data, has ended or has failed. Returns the state of each.
///
/// On this system, `poll` does not report the end of a FIFO, and only `select` does.
pub(crate) fn wait_for_input(files: &[BorrowedFd<'_>]) -> io::Result<Vec<bool>> {
    let is_selectable = |file: &BorrowedFd<'_>| {
        usize::try_from(file.as_raw_fd()).is_ok_and(|number| number < FD_SETSIZE)
    };
    if !files.iter().all(is_selectable) {
        return Err(io::Error::other("the process has too many open files"));
    }
    loop {
        let mut set = FdSet::new();
        for file in files {
            set.insert(*file);
        }
        match select(None, &mut set, None, None, None) {
            Ok(_) => return Ok(files.iter().map(|file| set.contains(*file)).collect()),
            Err(Errno::EINTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// Returns the path with which this process can open a terminal again. The path in `/dev/fd` would
/// only duplicate the descriptor, whose flags the duplicate shares.
pub(crate) fn path_of_terminal(terminal: &File) -> io::Result<PathBuf> {
    let name = ttyname(terminal, Vec::new())?;
    Ok(OsStr::from_bytes(name.as_bytes()).into())
}

/// Returns the path with which this process can open a file again.
pub(crate) fn path_of(file: BorrowedFd<'_>) -> PathBuf {
    format!("/dev/fd/{}", file.as_raw_fd()).into()
}

/// Frees the storage of a range of a file, which then contains zeros.
#[expect(unsafe_code, reason = "no safe library provides this call")]
pub(crate) fn punch_hole(file: &File, start: u64, size: u64) -> io::Result<()> {
    let offset = |value| libc::off_t::try_from(value).map_err(io::Error::other);
    let hole = libc::fpunchhole_t {
        fp_flags: 0,
        reserved: 0,
        fp_offset: offset(start)?,
        fp_length: offset(size)?,
    };
    // SAFETY: the kernel only reads the description of the range during the call.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PUNCHHOLE, &raw const hole) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
