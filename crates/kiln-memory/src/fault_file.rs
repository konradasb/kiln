//! Files that report or intercept memory accesses (`userfaultfd`).
//!
//! The modules that open such a file define its use.
#![expect(unsafe_code, reason = "the kernel is told which memory to watch")]

use std::ffi::c_void;
use std::os::fd::{FromRawFd, OwnedFd};
use std::ptr;

use kiln_units::ByteSize;
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::ioctl::{Ioctl, IoctlOutput, Opcode, Updater, ioctl, opcode};
use rustix::mm::{UserfaultfdFlags, userfaultfd};

use crate::{GuestMemory, MemoryError, RamRange};

/// The device that opens a userfaultfd for processes without permission for the system call.
const DEVICE: &str = "/dev/userfaultfd";

/// The version of the interface, which is also the type of its ioctl numbers.
pub(crate) const VERSION: u8 = 0xaa;

/// The flag `UFFD_USER_MODE_ONLY`, which `rustix` does not define.
const USER_MODE_ONLY: u32 = 1;

/// The kind of accesses that a file intercepts.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Watched {
    /// Accesses to missing pages, which block the thread.
    Missing,
    /// Writes to write-protected pages.
    Written,
}

/// The origin of the accesses that a file intercepts.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Origin {
    /// Accesses by programs and by the kernel, including those of a guest. This requires
    /// privileges.
    Everyone,
    /// Accesses by programs only. This requires no privileges.
    Programs,
}

/// The handshake with the kernel: `struct uffdio_api`.
#[derive(Debug)]
#[repr(C)]
struct Greeting {
    /// The requested version.
    version: u64,
    /// The requested features. The kernel replaces them by the supported ones.
    features: u64,
    /// The supported ioctls.
    requests: u64,
}

/// A range of addresses in this process: `struct uffdio_range`.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub(crate) struct AddressRange {
    /// The first address.
    pub(crate) start: u64,
    /// The size in bytes.
    pub(crate) length: u64,
}

/// The registration of a range: `struct uffdio_register`.
#[derive(Debug)]
#[repr(C)]
struct Registration {
    /// The range.
    range: AddressRange,
    /// The registration mode.
    mode: u64,
    /// The ioctls that the range supports.
    requests: u64,
}

/// The ioctl number of the handshake.
const GREET: u32 = opcode::read_write::<Greeting>(VERSION, 0x3f);

/// The ioctl number for the registration of a range.
const REGISTER: u32 = opcode::read_write::<Registration>(VERSION, 0x00);

/// The ioctl of the device that opens a file with the given flags.
struct Open(UserfaultfdFlags);

// SAFETY: the ioctl takes an integer, writes to no memory, and returns a new file descriptor that
// has no other owner.
unsafe impl Ioctl for Open {
    type Output = OwnedFd;

    const IS_MUTATING: bool = false;

    fn opcode(&self) -> Opcode {
        opcode::none(VERSION, 0x00)
    }

    fn as_ptr(&mut self) -> *mut c_void {
        ptr::without_provenance_mut(usize::try_from(self.0.bits()).unwrap_or(0))
    }

    unsafe fn output_from_ptr(file: IoctlOutput, _: *mut c_void) -> Result<OwnedFd, Errno> {
        // SAFETY: the ioctl succeeded, so this is a new file descriptor.
        Ok(unsafe { OwnedFd::from_raw_fd(file) })
    }
}

/// Opens a file with a feature.
pub(crate) fn open(feature: u64, origin: Origin) -> Result<OwnedFd, Errno> {
    let file = open_file(origin)?;
    let mut greeting = Greeting {
        version: VERSION.into(),
        features: feature,
        requests: 0,
    };
    // SAFETY: the ioctl takes a `struct uffdio_api` and writes to it.
    unsafe { ioctl(&file, Updater::<GREET, _>::new(&mut greeting)) }?;
    Ok(file)
}

/// Returns whether the kernel has a feature, or `None` if this process may not open such a file.
pub(crate) fn has_feature(feature: u64) -> Option<bool> {
    match open(feature, Origin::Programs) {
        Ok(_) => Some(true),
        Err(Errno::INVAL) => Some(false),
        Err(_) => None,
    }
}

/// Registers a range of guest memory with a file, until the file is closed.
pub(crate) fn register(file: &OwnedFd, range: AddressRange, watched: Watched) -> Result<(), Errno> {
    let mut registration = Registration {
        range,
        mode: match watched {
            Watched::Missing => 1 << 0,
            Watched::Written => 1 << 1,
        },
        requests: 0,
    };
    // SAFETY: the ioctl takes a `struct uffdio_register` and writes to it. The range is guest
    // memory, whose accesses may block for any time.
    unsafe { ioctl(file, Updater::<REGISTER, _>::new(&mut registration)) }
}

/// Opens a file before its handshake.
///
/// The host can deny the system call to unprivileged processes. They can have access to the device
/// instead, which a jail grants.
fn open_file(origin: Origin) -> Result<OwnedFd, Errno> {
    let flags = UserfaultfdFlags::CLOEXEC | UserfaultfdFlags::NONBLOCK;
    let flags = match origin {
        Origin::Everyone => flags,
        Origin::Programs => flags | UserfaultfdFlags::from_bits_retain(USER_MODE_ONLY),
    };
    // SAFETY: the file does not leave this module, which registers only ranges of guest memory, to
    // which no references exist.
    match unsafe { userfaultfd(flags) } {
        Err(Errno::PERM) => {}
        result => return result,
    }
    let device = rustix::fs::open(DEVICE, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty())?;
    // SAFETY: the ioctl takes the flags of the system call, and returns the same kind of file.
    unsafe { ioctl(&device, Open(flags)) }
}

/// Returns the location of a range of guest memory in this process. Parts of the range may be
/// unplugged.
pub(crate) fn address_range(
    memory: &GuestMemory,
    range: RamRange,
) -> Result<AddressRange, MemoryError> {
    let host = memory.mapped_range(range)?;
    let address = ByteSize::from_usize(host.as_ptr().expose_provenance());
    Ok(AddressRange {
        start: address.as_u64(),
        length: range.size.as_u64(),
    })
}
