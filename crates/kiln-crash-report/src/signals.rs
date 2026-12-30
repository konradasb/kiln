//! Handlers for the signals that a bug causes, and the async-signal-safe calls that they use.
//!
//! Handlers run on an alternate signal stack, because the stack of the thread may have overflowed.
//! The standard library allocates an alternate stack for the main thread and each thread it starts.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

use std::io;
use std::ptr;

use libc::{c_int, c_void, sigaction, siginfo_t};

use crate::ENDED_BY_SIGNAL;
use crate::message::{Message, REPORT_THE_BUG};
#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
use system::Registers;
pub(crate) use system::{thread_name, write};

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
    if system::is_sent(info) {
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
    if system::STACK_OVERFLOW.contains(&signal) && address.abs_diff(stack) <= NEAR_STACK {
        message.add(format_args!(
            "Kiln crashed: its stack is full ({name}), in the thread "
        ));
    } else {
        message.add(format_args!(
            "Kiln crashed: {name} for the address {address:#x}, in the thread "
        ));
    }
    message.add_thread(&thread_name());
    let offset = instruction.wrapping_sub(system::start_of_program());
    message.add(format_args!(" at kiln+{offset:#x}"));
    write(message.finish(REPORT_THE_BUG));
    // The instruction faults again after the return, and the default action of the signal
    // terminates the process. The core dump then contains the unchanged state of the thread.
    // SAFETY: the call only restores the default action.
    unsafe { libc::signal(signal, libc::SIG_DFL) };
    system::repeat(signal);
}

/// Terminates the process without running exit handlers.
pub(crate) fn end(code: c_int) -> ! {
    // SAFETY: the call does not return, and runs no code of the program.
    unsafe { libc::_exit(code) }
}
