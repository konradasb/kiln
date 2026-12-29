//! Handlers for the signals that a bug causes, and the async-signal-safe calls that they use.
//!
//! Handlers run on an alternate signal stack, because the stack of the thread may have overflowed.
//! The standard library allocates an alternate stack for the main thread and each thread it starts.

use std::io;
use std::ptr;

use libc::{c_int, c_void, sigaction, siginfo_t, ucontext_t};

use crate::ENDED_BY_SIGNAL;
use crate::message::{Message, REPORT_THE_BUG};

/// The handled signals and their names.
const SIGNALS: [(c_int, &str); 4] = [
    (libc::SIGSEGV, "SIGSEGV"),
    (libc::SIGBUS, "SIGBUS"),
    (libc::SIGILL, "SIGILL"),
    (libc::SIGFPE, "SIGFPE"),
];

/// The advice for a signal that another process sent.
const ENDED_FROM_OUTSIDE: &str = "find out why that process sent the signal";

/// The largest distance in bytes between the stack pointer and the faulting address of a stack
/// overflow. The compiler probes each page of a large stack frame before use.
const NEAR_STACK: usize = 64 << 10;

/// The largest size of a thread name in bytes, including the terminating zero.
const THREAD_NAME_SIZE: usize = 16;

unsafe extern "C" {
    /// The start of the program in memory, defined by the linker.
    static __ehdr_start: u8;
}

/// Installs [`on_crash`] as the handler of each signal.
pub(crate) fn install() -> io::Result<()> {
    let handler: extern "C" fn(c_int, *mut siginfo_t, *mut c_void) = on_crash;
    // SAFETY: a zeroed `sigaction` is valid: it has no handler, no flags and an empty mask.
    let mut action: sigaction = unsafe { std::mem::zeroed() };
    #[expect(
        clippy::as_conversions,
        reason = "the C library takes the handler as an integer"
    )]
    {
        action.sa_sigaction = handler as libc::sighandler_t;
    }
    action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
    // No other signal may interrupt the handler, including `SIGXFSZ`.
    // SAFETY: the pointer is to the mask of the local `action`.
    unsafe { libc::sigfillset(&raw mut action.sa_mask) };
    for (signal, _) in SIGNALS {
        // SAFETY: `action` is valid, and its handler has the signature that `SA_SIGINFO` requires.
        // The handler takes no lock and does not allocate.
        let result = unsafe { sigaction(signal, &raw const action, ptr::null_mut()) };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Reports the signal and terminates the process.
extern "C" fn on_crash(signal: c_int, info: *mut siginfo_t, context: *mut c_void) {
    let known = SIGNALS.iter().find(|(number, _)| *number == signal);
    let name = known.map_or("a signal", |(_, name)| name);
    let mut message = Message::new();
    // SAFETY: the kernel passes a valid `siginfo_t`.
    let info = unsafe { &*info };
    if info.si_code <= 0 {
        // A process sent the signal, so a return from the handler would not raise it again.
        // SAFETY: the information on a sent signal contains the process ID of the sender.
        let sender = unsafe { info.si_pid() };
        message.add(format_args!(
            "Kiln was ended by {name}, which the process {sender} sent, in the thread "
        ));
        message.add_thread(&thread_name());
        write(message.finish(ENDED_FROM_OUTSIDE));
        end(ENDED_BY_SIGNAL.saturating_add(signal));
    }
    // SAFETY: the information on a fault contains the faulting address.
    let address = unsafe { info.si_addr() }.addr();
    // SAFETY: with `SA_SIGINFO`, the kernel passes a valid `ucontext_t`.
    let Registers { instruction, stack } = Registers::of(unsafe { &*context.cast() });
    if signal == libc::SIGSEGV && address.abs_diff(stack) <= NEAR_STACK {
        message.add(format_args!(
            "Kiln crashed: its stack is full ({name}), in the thread "
        ));
    } else {
        message.add(format_args!(
            "Kiln crashed: {name} for the address {address:#x}, in the thread "
        ));
    }
    message.add_thread(&thread_name());
    let offset = instruction.wrapping_sub((&raw const __ehdr_start).addr());
    message.add(format_args!(" at kiln+{offset:#x}"));
    write(message.finish(REPORT_THE_BUG));
    // The instruction faults again after the return, and the default action of the signal
    // terminates the process. The core dump then contains the unchanged state of the thread.
    // SAFETY: the call only restores the default action.
    unsafe { libc::signal(signal, libc::SIG_DFL) };
}

/// The registers that locate an interrupted thread.
struct Registers {
    /// The instruction pointer.
    instruction: usize,
    /// The stack pointer.
    stack: usize,
}

impl Registers {
    /// Returns those of an interrupted thread.
    #[cfg(target_arch = "x86_64")]
    fn of(context: &ucontext_t) -> Self {
        let register = |number: c_int| {
            let number = usize::try_from(number).ok();
            let value = number.and_then(|number| context.uc_mcontext.gregs.get(number));
            value.map_or(0, |value| {
                usize::try_from(value.cast_unsigned()).unwrap_or(0)
            })
        };
        Self {
            instruction: register(libc::REG_RIP),
            stack: register(libc::REG_RSP),
        }
    }

    /// Returns those of an interrupted thread.
    #[cfg(target_arch = "aarch64")]
    fn of(context: &ucontext_t) -> Self {
        Self {
            instruction: usize::try_from(context.uc_mcontext.pc).unwrap_or(0),
            stack: usize::try_from(context.uc_mcontext.sp).unwrap_or(0),
        }
    }
}

/// Returns the name of this thread, padded with zeros. The name comes from the kernel, because the
/// standard library may allocate memory for the same request.
pub(crate) fn thread_name() -> [u8; THREAD_NAME_SIZE] {
    let mut name = [0; THREAD_NAME_SIZE];
    // SAFETY: the kernel writes at most 16 bytes, which is the size of the array.
    unsafe { libc::prctl(libc::PR_GET_NAME, name.as_mut_ptr()) };
    name
}

/// Writes to standard error without a lock, and without blocking on a full pipe.
pub(crate) fn write(text: &[u8]) {
    let part = libc::iovec {
        iov_base: text.as_ptr().cast_mut().cast(),
        iov_len: text.len(),
    };
    let (file, count, end) = (libc::STDERR_FILENO, 1, -1_i64);
    let how = libc::RWF_NOWAIT;
    // SAFETY: the kernel reads one part, which is `text`, and writes to no memory. The position -1
    // selects the current offset of the file.
    let result = unsafe {
        libc::syscall(
            libc::SYS_pwritev2,
            file,
            &raw const part,
            count,
            end,
            end,
            how,
        )
    };
    // Some files and terminals do not support `RWF_NOWAIT`, and before Linux 6.4, pipes do not.
    if result == -1 && last_error() != libc::EAGAIN && accepts_text(file) {
        // SAFETY: the kernel reads `text`, and writes to no memory.
        unsafe { libc::write(file, text.as_ptr().cast(), text.len()) };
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
    let at_once = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let (count, no_mask, mask_size) = (1_usize, ptr::null::<libc::sigset_t>(), 0_usize);
    // SAFETY: the kernel reads the time, and reads and writes one request. Both are local.
    let ready = unsafe {
        libc::syscall(
            libc::SYS_ppoll,
            &raw mut request,
            count,
            &raw const at_once,
            no_mask,
            mask_size,
        )
    };
    ready != 0
}

/// Returns the error number of the last failed call.
fn last_error() -> c_int {
    // SAFETY: the C library returns a valid pointer to the error number of this thread.
    unsafe { *libc::__errno_location() }
}

/// Terminates the process without running exit handlers.
pub(crate) fn end(code: c_int) -> ! {
    // SAFETY: the call does not return, and runs no code of the program.
    unsafe { libc::_exit(code) }
}

#[cfg(test)]
mod tests {
    use std::io::{Write, pipe};
    use std::os::fd::AsRawFd;

    use super::*;

    #[test]
    fn a_full_pipe_accepts_no_text() {
        let (_reader, mut writer) = pipe().unwrap();
        assert!(accepts_text(writer.as_raw_fd()));
        // SAFETY: the pipe is open, and the call changes only its flags.
        unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        while writer.write(&[b'.'; 4096]).is_ok() {}
        assert!(!accepts_text(writer.as_raw_fd()));
    }
}
