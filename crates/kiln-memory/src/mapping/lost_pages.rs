//! Handler for accesses to pages of a file that has become unreadable.
//!
//! A file can be truncated, and its disk can fail. A thread that accesses such a page receives
//! `SIGBUS`, which would kill the process without a message. The handler in this module records the
//! loss, maps a page of zeros in place of the lost one, and signals the thread that stops the VM.
//! The interrupted thread continues, and detects the loss before any data leaves the VM.
//!
//! KVM and other parts of the kernel receive an error instead of a signal, which their callers
//! handle.
//!
//! A signal handler cannot take locks or allocate memory. The watched ranges are therefore in a
//! table of fixed size that consists of atomics.

use std::io;
use std::ops::Range;
use std::os::fd::{AsRawFd, BorrowedFd, RawFd};
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};

use libc::{c_int, c_void, siginfo_t};
use rustix::mm::{MapFlags, ProtFlags, mmap_anonymous};

use super::PAGE_SIZE;

/// The start address of an unused entry.
const FREE: usize = 0;

/// The start address of an entry during its initialisation. No mapping starts at this address.
const TAKEN: usize = 1;

/// The value for no signal file.
const NO_SIGNAL: RawFd = -1;

/// The watched ranges. A VM has at most three for its RAM, and one for each attached file. Most
/// processes have one VM.
static ENTRIES: [Entry; 64] = [const { Entry::new() }; 64];

/// A watched range.
struct Entry {
    /// The number of ranges that have used this entry. Each new range increments it before it
    /// changes the addresses.
    generation: AtomicUsize,
    /// The first address, or [`FREE`] or [`TAKEN`].
    start: AtomicUsize,
    /// The end address, exclusive.
    end: AtomicUsize,
    /// Whether a page of the range was lost.
    is_lost: AtomicBool,
    /// The file descriptor to signal, or [`NO_SIGNAL`].
    signal: AtomicI32,
}

impl Entry {
    /// Returns an unused entry.
    const fn new() -> Self {
        Self {
            generation: AtomicUsize::new(0),
            start: AtomicUsize::new(FREE),
            end: AtomicUsize::new(0),
            is_lost: AtomicBool::new(false),
            signal: AtomicI32::new(NO_SIGNAL),
        }
    }

    /// Returns whether the range contains an address.
    fn has(&self, address: usize) -> bool {
        let generation = self.generation.load(Ordering::Acquire);
        let start = self.start.load(Ordering::Acquire);
        let end = self.end.load(Ordering::Acquire);
        // If the entry was reused in the meantime, the addresses may belong to different ranges. A
        // load that returned an address of a later range makes its generation visible here.
        let is_whole = self.generation.load(Ordering::Acquire) == generation;
        start > TAKEN && is_whole && (start..end).contains(&address)
    }
}

/// A watched range of addresses, until it is dropped.
#[derive(Debug)]
pub(super) struct Watch {
    /// The index of the entry.
    index: usize,
}

impl Watch {
    /// Starts to watch a range.
    ///
    /// # Errors
    ///
    /// Fails if the table is full, or if the signal handler cannot be installed.
    pub(super) fn new(range: Range<usize>) -> io::Result<Self> {
        install_handler()?;
        let index = ENTRIES.iter().position(|entry| {
            let taken =
                entry
                    .start
                    .compare_exchange(FREE, TAKEN, Ordering::AcqRel, Ordering::Relaxed);
            taken.is_ok()
        });
        let watch = Self {
            index: index.ok_or_else(|| {
                io::Error::other("too many VMs with memory from files in this process")
            })?,
        };
        if let Some(entry) = watch.entry() {
            entry.generation.fetch_add(1, Ordering::Release);
            entry.is_lost.store(false, Ordering::Relaxed);
            entry.signal.store(NO_SIGNAL, Ordering::Relaxed);
            entry.end.store(range.end, Ordering::Release);
            entry.start.store(range.start, Ordering::Release);
        }
        Ok(watch)
    }

    /// Returns whether a page of the range was lost.
    pub(super) fn has_seen_loss(&self) -> bool {
        self.entry()
            .is_some_and(|entry| entry.is_lost.load(Ordering::Acquire))
    }

    /// Resets the record of lost pages.
    pub(super) fn forget_loss(&self) {
        if let Some(entry) = self.entry() {
            entry.is_lost.store(false, Ordering::Release);
        }
    }

    /// Sets the file to signal at each loss. The file must remain open for as long as the range is
    /// watched.
    pub(super) fn signal_to(&self, signal: BorrowedFd<'_>) {
        if let Some(entry) = self.entry() {
            entry.signal.store(signal.as_raw_fd(), Ordering::Release);
        }
    }

    /// Returns the entry, which always exists.
    fn entry(&self) -> Option<&'static Entry> {
        ENTRIES.get(self.index)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(entry) = self.entry() {
            entry.start.store(FREE, Ordering::Release);
        }
    }
}

/// The previous signal action.
static PREVIOUS: OnceLock<libc::sigaction> = OnceLock::new();

/// Installs [`on_lost_page`] as the signal handler, unless it is already installed.
fn install_handler() -> io::Result<()> {
    /// The error number of a failed installation.
    static OUTCOME: OnceLock<Option<i32>> = OnceLock::new();
    let error = OUTCOME.get_or_init(|| {
        let handler: extern "C" fn(c_int, *mut siginfo_t, *mut c_void) = on_lost_page;
        // SAFETY: a zeroed `sigaction` is valid. It has no handler, flags or mask.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut previous = action;
        #[expect(
            clippy::as_conversions,
            reason = "the C library takes the function pointer as an integer"
        )]
        {
            action.sa_sigaction = handler as libc::sighandler_t;
        }
        action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        // SAFETY: `action` is valid, and its handler has the signature for `SA_SIGINFO`. The
        // handler only performs async-signal-safe operations: atomics and system calls.
        let result = unsafe { libc::sigaction(libc::SIGBUS, &raw const action, &raw mut previous) };
        PREVIOUS.get_or_init(|| previous);
        (result != 0).then(|| io::Error::last_os_error().raw_os_error().unwrap_or(0))
    });
    error.map_or(Ok(()), |error| Err(io::Error::from_raw_os_error(error)))
}

/// Handles an access to a lost page. All other faults have the same effect as without this handler.
/// A signal that a process sent has no effect.
///
/// No successful call in this function changes `errno` of the interrupted code: rustix performs
/// system calls without the C library. The C library can only fail to restore the previous action,
/// and the process then ends at the next fault.
extern "C" fn on_lost_page(_signal: c_int, info: *mut siginfo_t, _context: *mut c_void) {
    // SAFETY: the kernel passes a valid `siginfo_t`.
    let info = unsafe { &*info };
    // The sender chooses the address, so it must not lead to a new mapping.
    if info.si_code <= 0 {
        return;
    }
    // SAFETY: the information on a fault contains its address.
    let address = unsafe { info.si_addr() }.addr();
    let entry = ENTRIES.iter().find(|entry| entry.has(address));
    if !entry.is_some_and(|entry| replace_lost_page(entry, address)) {
        // The access is repeated as soon as this function returns, and the previous action then
        // handles the signal.
        match PREVIOUS.get() {
            // SAFETY: this is the action that the kernel returned.
            Some(previous) => unsafe {
                libc::sigaction(libc::SIGBUS, previous, ptr::null_mut());
            },
            // SAFETY: this installs the default action.
            None => unsafe {
                libc::signal(libc::SIGBUS, libc::SIG_DFL);
            },
        }
    }
}

/// Maps a page of zeros at an address in a watched range. Returns whether the operation succeeded.
fn replace_lost_page(entry: &Entry, address: usize) -> bool {
    // A thread that reads the zeros must also see this flag.
    entry.is_lost.store(true, Ordering::Release);
    let page = address & !(PAGE_SIZE.wrapping_sub(1));
    let protection = ProtFlags::READ | ProtFlags::WRITE;
    let flags = MapFlags::FIXED | MapFlags::NORESERVE | MapFlags::PRIVATE;
    // SAFETY: the page is in a mapping of guest memory, which exists during the access, and whose
    // content may change at any time. The kernel chose the addresses of the mapping, and no other
    // code has pointers to them.
    let mapped = unsafe {
        let start = ptr::with_exposed_provenance_mut(page);
        mmap_anonymous(start, PAGE_SIZE, protection, flags)
    };
    let signal = entry.signal.load(Ordering::Acquire);
    if signal != NO_SIGNAL {
        // SAFETY: the owner of the file keeps it open for as long as the range is watched.
        let signal = unsafe { BorrowedFd::borrow_raw(signal) };
        // The write only fails after 2^64 - 1 unread signals.
        let _ = rustix::io::write(signal, &1_u64.to_ne_bytes());
    }
    mapped.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_watched_until_the_watch_is_dropped() {
        // No mapping of a process has these addresses.
        let range = 0x1000..0x3000;
        let has = |address| ENTRIES.iter().any(|entry| entry.has(address));
        assert!(!has(0x1000));
        let watch = Watch::new(range).unwrap();
        assert!(has(0x1000) && has(0x2fff));
        assert!(!has(0xfff) && !has(0x3000));
        assert!(!watch.has_seen_loss());
        drop(watch);
        assert!(!has(0x1000));
    }

    // macOS does not tell the handler whether a program sent the signal. The previous action then
    // applies to the next loss, which ends the process.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_sent_signal_neither_marks_a_loss_nor_removes_the_handler() {
        let watch = Watch::new(0x5000..0x6000).unwrap();
        let handler = || {
            // SAFETY: a zeroed `sigaction` is valid, and the call only reads the current action.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                libc::sigaction(libc::SIGBUS, ptr::null(), &raw mut action);
                action.sa_sigaction
            }
        };
        let installed = handler();
        assert_ne!(installed, libc::SIG_DFL);
        // SAFETY: the handler ignores a signal that is not a fault.
        assert_eq!(unsafe { libc::raise(libc::SIGBUS) }, 0);
        assert_eq!(handler(), installed);
        assert!(!watch.has_seen_loss());
    }
}
