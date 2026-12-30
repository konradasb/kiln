//! Crash reports for panics, fatal signals and failed allocations of the Kiln process.
//!
//! A signal can interrupt a thread at any instruction: while it holds a lock, writes a message or
//! allocates memory. A handler that needs any of these would deadlock on its own thread. All
//! handlers therefore only assemble a message on the stack and write it with one system call, which
//! does not block on a full pipe.
//!
//! A crash writes no metrics and cleans nothing up. Whatever manages the VM must already expect its
//! process to disappear, for example after `kill -9`.
#![deny(unsafe_code)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[expect(unsafe_code, reason = "a global allocator is unsafe to implement")]
mod failed_allocations;
mod message;
#[expect(unsafe_code, reason = "no safe library handles signals of this kind")]
mod signals;

use std::panic::{self, PanicHookInfo};

pub use failed_allocations::ReportingAllocator;
use message::{Message, REPORT_THE_BUG};

/// The offset between a signal number and the exit code of a process that the signal terminated.
/// Shells use the same convention.
const ENDED_BY_SIGNAL: i32 = 128;

/// The exit code of an aborted process.
const ENDED_BY_ABORT: i32 = ENDED_BY_SIGNAL + libc::SIGABRT;

/// Installs the reports for panics and for signals that a bug causes. The main thread of a program
/// calls this before it does anything else. Failed allocations need a [`ReportingAllocator`].
///
/// A fault terminates the process with its signal. A panic in any thread terminates the process
/// with the exit code 134, as an abort would.
///
/// # Errors
///
/// Fails if the kernel rejects the handlers.
pub fn report_crashes() -> std::io::Result<()> {
    panic::set_hook(Box::new(end_after_panic));
    signals::install()
}

/// Reports a panic and terminates the process. Unlike the standard library, this neither blocks on
/// standard error nor sends a signal, which the seccomp filters of most threads forbid.
fn end_after_panic(info: &PanicHookInfo<'_>) {
    let mut message = Message::new();
    let reason = info.payload_as_str().unwrap_or("without a reason");
    message.add(format_args!("Kiln crashed: {reason}, in the thread "));
    message.add_thread(&signals::thread_name());
    if let Some(place) = info.location() {
        message.add(format_args!(" at {place}"));
    }
    signals::write(message.finish(REPORT_THE_BUG));
    signals::end(ENDED_BY_ABORT)
}
