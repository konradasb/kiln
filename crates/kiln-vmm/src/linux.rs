//! The parts of this crate that depend on the system calls of Linux. The module `macos` provides
//! the same names.

mod alarm;
mod kill_timer;
mod placement;
mod wake_alarm;

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};

use kiln_kvm::Kvm;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{FallocateFlags, FileType, Mode, OFlags, ResolveFlags, fallocate, fstat, openat2};
use rustix::io::retry_on_intr;

pub(crate) use alarm::{alarm_at, time_since_boot};
pub(crate) use kill_timer::KillTimer;
pub(crate) use placement::Placement;
pub(crate) use wake_alarm::{WakeAlarm, time_asleep};

use crate::machine::HostFeature;

/// The hypervisor of this system.
pub(crate) type HostHypervisor = Kvm;

/// Whether a process can create a VM only after the end of its previous one. KVM has no such limit.
pub(crate) const HAS_ONE_VM_PER_PROCESS: bool = false;

/// Whether the hypervisor saves the interrupt controller in a private format, instead of its
/// registers.
pub(crate) const HAS_OPAQUE_INTERRUPT_STATE: bool = false;

/// Does nothing, because the buffers of Linux are large enough for the contents of a VM.
#[expect(clippy::unnecessary_wraps, reason = "the call can fail on macOS")]
pub(crate) fn prepare_for_transfer(_socket: impl AsFd) -> io::Result<()> {
    Ok(())
}

/// The features that this system lacks.
pub(crate) const MISSING_FEATURES: &[HostFeature] = &[];

/// The flags of a file that bypasses the page cache.
///
/// # Errors
///
/// Never.
#[expect(clippy::unnecessary_wraps, reason = "macOS has no such flag")]
pub(crate) fn flags_without_page_cache() -> io::Result<OFlags> {
    Ok(OFlags::DIRECT)
}

/// Opens a file in a directory. No symbolic link in the path can lead out of the directory.
pub(crate) fn open_beneath(
    directory: impl AsFd,
    name: &Path,
    flags: OFlags,
) -> io::Result<OwnedFd> {
    let no_mode = Mode::empty();
    Ok(openat2(
        directory,
        name,
        flags,
        no_mode,
        ResolveFlags::BENEATH,
    )?)
}

/// Returns whether a file has been opened only as a reference to its path, without any access.
pub(crate) fn is_only_a_path(flags: OFlags) -> bool {
    flags.contains(OFlags::PATH)
}

/// Returns the type and the size of a file.
pub(crate) fn type_and_size(file: &File) -> io::Result<(FileType, u64)> {
    let status = fstat(file)?;
    let size = u64::try_from(status.st_size).map_err(io::Error::other)?;
    Ok((FileType::from_raw_mode(status.st_mode), size))
}

/// Waits until one of these files has data, has ended or has failed. Returns the state of each.
pub(crate) fn wait_for_input(files: &[BorrowedFd<'_>]) -> io::Result<Vec<bool>> {
    let mut files: Vec<_> = files
        .iter()
        .map(|file| PollFd::new(file, PollFlags::IN))
        .collect();
    retry_on_intr(|| poll(&mut files, None))?;
    Ok(files
        .iter()
        .map(|file| !file.revents().is_empty())
        .collect())
}

/// Returns the path with which this process can open a terminal again.
pub(crate) fn path_of_terminal(terminal: &File) -> io::Result<PathBuf> {
    path_of(terminal.as_fd())
}

/// Returns the path with which this process can open a file again. The new open file has its own
/// lock, offset and flags.
#[expect(clippy::unnecessary_wraps, reason = "the calls of macOS can fail")]
pub(crate) fn path_of(file: BorrowedFd<'_>) -> io::Result<PathBuf> {
    Ok(format!("/proc/self/fd/{}", file.as_raw_fd()).into())
}

/// Frees the storage of a range of a file, which then contains zeros.
pub(crate) fn punch_hole(file: &File, start: u64, size: u64) -> io::Result<()> {
    let flags = FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE;
    Ok(fallocate(file, flags, start, size)?)
}
