//! The calls of macOS that a handler uses.

mod loaded_images;

use std::mem;
use std::ptr;

use libc::{c_int, kevent64_s, siginfo_t, ucontext_t};

pub(super) use loaded_images::{Place, prepare};

/// The signals of a stack overflow. An access to the guard page below a stack causes `SIGBUS`.
pub(super) const STACK_OVERFLOW: &[c_int] = &[libc::SIGSEGV, libc::SIGBUS];

/// The largest size of a thread name in bytes, including the terminating zero.
const THREAD_NAME_SIZE: usize = 64;

/// Returns false, because macOS does not report whether a process sent the signal: the information
/// is that of a fault in both cases.
pub(super) fn is_sent(_info: &siginfo_t) -> bool {
    false
}

/// Sends the signal to this thread, which receives it after the handler. A signal that another
/// process sent would otherwise not terminate the process.
pub(super) fn repeat(signal: c_int) {
    // SAFETY: the call changes no memory of the program.
    unsafe { libc::pthread_kill(libc::pthread_self(), signal) };
}

/// The registers that locate an interrupted thread.
pub(super) struct Registers {
    /// The instruction pointer.
    pub(super) instruction: usize,
    /// The stack pointer.
    pub(super) stack: usize,
}

impl Registers {
    /// Returns those of an interrupted thread.
    #[cfg(target_arch = "aarch64")]
    pub(super) fn of(context: &ucontext_t) -> Self {
        // SAFETY: the kernel passes a pointer to the registers, or none.
        let registers = unsafe { context.uc_mcontext.as_ref() };
        registers.map_or(Self::NONE, |registers| Self {
            instruction: usize::try_from(registers.__ss.__pc).unwrap_or(0),
            stack: usize::try_from(registers.__ss.__sp).unwrap_or(0),
        })
    }

    /// Returns those of an interrupted thread.
    #[cfg(target_arch = "x86_64")]
    pub(super) fn of(context: &ucontext_t) -> Self {
        // SAFETY: the kernel passes a pointer to the registers, or none.
        let registers = unsafe { context.uc_mcontext.as_ref() };
        registers.map_or(Self::NONE, |registers| Self {
            instruction: usize::try_from(registers.__ss.__rip).unwrap_or(0),
            stack: usize::try_from(registers.__ss.__rsp).unwrap_or(0),
        })
    }

    /// Unknown registers.
    const NONE: Self = Self {
        instruction: 0,
        stack: 0,
    };
}

/// Returns the name of this thread, padded with zeros. The C library copies the name from its own
/// record of the thread, and takes no lock for the current thread.
pub(crate) fn thread_name() -> [u8; THREAD_NAME_SIZE] {
    let mut name = [0; THREAD_NAME_SIZE];
    // SAFETY: the C library writes at most the size of the array.
    unsafe { libc::pthread_getname_np(libc::pthread_self(), name.as_mut_ptr().cast(), name.len()) };
    name
}

/// Writes to standard error without a lock, and without blocking on a full pipe.
pub(crate) fn write(mut text: &[u8]) {
    while !text.is_empty() {
        let size = room(libc::STDERR_FILENO).min(text.len());
        // SAFETY: the kernel reads at most the size of `text`, and writes to no memory.
        let written = unsafe { libc::write(libc::STDERR_FILENO, text.as_ptr().cast(), size) };
        match usize::try_from(written) {
            Ok(written) if written > 0 => text = text.get(written..).unwrap_or_default(),
            _ => return,
        }
    }
}

/// Returns the number of bytes that a file accepts without blocking.
fn room(file: c_int) -> usize {
    if !is_writable(file) {
        0
    } else if is_pipe(file) {
        room_in_pipe(file).unwrap_or(libc::PIPE_BUF)
    } else {
        // Other files are writable only if they have room for a message.
        usize::MAX
    }
}

/// Returns whether a file accepts any data without blocking.
fn is_writable(file: c_int) -> bool {
    let mut request = libc::pollfd {
        fd: file,
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: the kernel reads and writes one request, which is local.
    unsafe { libc::poll(&raw mut request, 1, 0) != 0 }
}

/// Returns whether a file is a pipe or a FIFO.
fn is_pipe(file: c_int) -> bool {
    // SAFETY: a zeroed `stat` is valid, because it contains only integers.
    let mut status: libc::stat = unsafe { mem::zeroed() };
    // SAFETY: the kernel writes only to the local `status`.
    let result = unsafe { libc::fstat(file, &raw mut status) };
    result == 0 && status.st_mode & libc::S_IFMT == libc::S_IFIFO
}

/// Returns the free space of a writable pipe or FIFO, or `None` if the process has no free file
/// descriptor. `poll` reports a pipe with 512 free bytes and a FIFO with one free byte as writable,
/// and a longer write would block.
fn room_in_pipe(file: c_int) -> Option<usize> {
    let mut event = kevent64_s {
        ident: u64::try_from(file).ok()?,
        filter: libc::EVFILT_WRITE,
        flags: libc::EV_ADD,
        fflags: 0,
        data: 0,
        udata: 0,
        ext: [0; 2],
    };
    // SAFETY: the call takes no arguments.
    let queue = unsafe { libc::kqueue() };
    if queue < 0 {
        return None;
    }
    let flags = libc::KEVENT_FLAG_IMMEDIATE;
    let place = &raw mut event;
    // SAFETY: the kernel reads one event and then writes at most one, to the same local variable.
    let count = unsafe { libc::kevent64(queue, place, 1, place, 1, flags, ptr::null()) };
    // SAFETY: this function has created the queue, and nothing else uses it.
    unsafe { libc::close(queue) };
    if count == 1 {
        usize::try_from(event.data).ok()
    } else {
        Some(0)
    }
}
