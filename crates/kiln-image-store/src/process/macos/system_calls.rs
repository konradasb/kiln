//! System calls without a safe interface in a library.

use std::io::{self, ErrorKind};
use std::mem::{self, MaybeUninit};
use std::os::fd::RawFd;
use std::ptr::{self, NonNull};

use libc::{c_void, rusage_info_v0};
use nix::errno::Errno;
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use rustix::process::Pid;

/// The size of the header of a [`ResultMemory`], which contains the size of the result. The kernel
/// aligns a mapping to a page, so the header is aligned too.
const HEADER: usize = mem::size_of::<usize>();

/// A result that a process returns in memory, because it must not reach a disk.
///
/// macOS has no files that exist only in memory and that a process can write to. This is therefore
/// memory that a process shares with its forks.
#[derive(Debug)]
pub(crate) struct ResultMemory {
    /// The start of the mapping.
    start: NonNull<u8>,
    /// The size of the mapping.
    size: usize,
}

impl ResultMemory {
    /// Creates empty memory for a result with at most `max_size` bytes. It occupies storage only
    /// when it is used.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot provide the memory.
    pub(crate) fn new(max_size: u64) -> io::Result<Self> {
        let max_size = usize::try_from(max_size).map_err(io::Error::other)?;
        let size = max_size.checked_add(HEADER).ok_or(ErrorKind::OutOfMemory)?;
        // SAFETY: a new mapping at an address that the kernel chooses affects no other memory.
        let start = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if start == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let start = NonNull::new(start.cast()).ok_or(ErrorKind::OutOfMemory)?;
        Ok(Self { start, size })
    }

    /// Returns no open file, because a fork inherits the memory.
    #[expect(clippy::unused_self, reason = "Linux needs the file of the memory")]
    pub(crate) fn descriptor(&self) -> Option<RawFd> {
        None
    }

    /// Returns the maximum size of the result.
    fn capacity(&self) -> usize {
        self.size.saturating_sub(HEADER)
    }

    /// Writes the result, in the process.
    pub(crate) fn write(&mut self, result: &[u8]) -> io::Result<()> {
        if result.len() > self.capacity() {
            return Err(ErrorKind::FileTooLarge.into());
        }
        // SAFETY: the mapping has room for the header and `capacity` bytes, and the header is
        // aligned. No reference to the mapping exists, and its memory is not part of `result`.
        unsafe {
            let content = self.start.add(HEADER);
            ptr::copy_nonoverlapping(result.as_ptr(), content.as_ptr(), result.len());
            self.start.cast::<usize>().write(result.len());
        }
        Ok(())
    }

    /// Reads the result after the end of the process, which can have written anything.
    #[expect(clippy::unnecessary_wraps, reason = "the call of Linux can fail")]
    pub(crate) fn read(&self) -> io::Result<Vec<u8>> {
        // SAFETY: the header is aligned and part of the mapping, and each value is a valid number.
        let size = unsafe { self.start.cast::<usize>().read() }.min(self.capacity());
        let mut result = vec![0; size];
        // SAFETY: the mapping has at least `size` bytes after the header, all of which are
        // initialized, because a new mapping contains zeros. The vector is other memory.
        unsafe {
            let content = self.start.add(HEADER);
            ptr::copy_nonoverlapping(content.as_ptr(), result.as_mut_ptr(), size);
        }
        Ok(result)
    }
}

impl Drop for ResultMemory {
    fn drop(&mut self) {
        // SAFETY: the mapping has this size, and nothing refers to it any more.
        let _ = unsafe { libc::munmap(self.start.as_ptr().cast(), self.size) };
    }
}

/// Starts a thread that ends this process with an exit code when the queue has an event.
///
/// The standard library takes a lock at the start of a thread. In a fork of a program with several
/// threads, such as the tests, another thread can have held it, and nobody would release it.
pub(super) fn exit_after(queue: Kqueue, exit_code: u8) -> io::Result<()> {
    let event = Box::into_raw(Box::new((queue, exit_code)));
    let mut thread = MaybeUninit::<libc::pthread_t>::uninit();
    // SAFETY: the kernel writes the thread to valid memory. The thread becomes the only owner of
    // the box, which has the type that the function expects.
    let result = unsafe {
        libc::pthread_create(
            thread.as_mut_ptr(),
            ptr::null(),
            wait_and_exit,
            event.cast(),
        )
    };
    if result == 0 {
        return Ok(());
    }
    // SAFETY: no thread exists, so this function still owns the box.
    drop(unsafe { Box::from_raw(event) });
    Err(io::Error::from_raw_os_error(result))
}

/// Waits for an event of the queue in a box from [`exit_after`], and ends the process.
extern "C" fn wait_and_exit(event: *mut c_void) -> *mut c_void {
    // SAFETY: the pointer is from `exit_after`, which has passed the ownership to this thread.
    let (queue, exit_code) = *unsafe { Box::from_raw(event.cast::<(Kqueue, u8)>()) };
    let filter = EventFilter::EVFILT_PROC;
    let mut events = [KEvent::new(
        0,
        filter,
        EvFlags::empty(),
        FilterFlag::empty(),
        0,
        0,
    )];
    while queue.kevent(&[], &mut events, None) == Err(Errno::EINTR) {}
    // SAFETY: this ends the process at once. Exit handlers must not run, because the other thread
    // still uses the memory.
    unsafe { libc::_exit(exit_code.into()) }
}

/// Returns the memory that a process uses, in bytes, as the Activity Monitor shows it.
pub(super) fn memory_of(process: Pid) -> io::Result<u64> {
    let mut usage = MaybeUninit::<rusage_info_v0>::zeroed();
    // SAFETY: with this flavour, the kernel writes one structure of this type.
    let result = unsafe {
        libc::proc_pid_rusage(
            process.as_raw_pid(),
            libc::RUSAGE_INFO_V0,
            usage.as_mut_ptr().cast(),
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the structure consists of integers, for which zeros are valid too.
    Ok(unsafe { usage.assume_init() }.ri_phys_footprint)
}
