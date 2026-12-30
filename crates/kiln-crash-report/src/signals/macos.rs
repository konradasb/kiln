//! The calls of macOS that a handler uses.

use libc::{c_int, siginfo_t, ucontext_t};

/// The signals of a stack overflow. An access to the guard page below a stack causes `SIGBUS`.
pub(super) const STACK_OVERFLOW: &[c_int] = &[libc::SIGSEGV, libc::SIGBUS];

/// The largest size of a thread name in bytes, including the terminating zero.
const THREAD_NAME_SIZE: usize = 64;

unsafe extern "C" {
    /// The start of the program in memory, defined by the linker.
    static _mh_execute_header: u8;
}

/// Returns the address of the start of the program in memory.
pub(super) fn start_of_program() -> usize {
    (&raw const _mh_execute_header).addr()
}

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
pub(crate) fn write(text: &[u8]) {
    if accepts_text(libc::STDERR_FILENO) {
        // SAFETY: the kernel reads `text`, and writes to no memory.
        unsafe { libc::write(libc::STDERR_FILENO, text.as_ptr().cast(), text.len()) };
    }
}

/// Returns whether a write to a file does not block. A pipe that accepts any data accepts a
/// message, because a message is smaller than a page.
fn accepts_text(file: c_int) -> bool {
    let mut request = libc::pollfd {
        fd: file,
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: the kernel reads and writes one request, which is local.
    unsafe { libc::poll(&raw mut request, 1, 0) != 0 }
}
