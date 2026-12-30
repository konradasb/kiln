//! The check for other threads before a fork.
//!
//! A child has only the thread that forked. If it needs a lock that another thread held at that
//! time, it waits forever. The locks of the global allocator and of the logger are part of the
//! program, so a library can neither take them before a fork nor find out whether they support
//! forks. It can only count the threads, and require a statement from a program that has several.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::system;

/// Whether the program has called [`allow_forks_with_threads`].
static ARE_ALLOWED: AtomicBool = AtomicBool::new(false);

/// Allows Kiln to fork this process while it has several threads. The setting applies until the end
/// of the process, and its children inherit it.
///
/// The file servers of shared directories and the ring server of a forkable VM are forks that
/// allocate memory and write to the log. Without this call, they start only in a process with a
/// single thread.
///
/// # Safety
///
/// A child must be able to use the following parts of the program, whatever other threads were
/// doing at the time of the fork:
///
/// - the global allocator, as with those of musl, glibc and macOS, which Rust uses by default.
///   `dlmalloc` needs a call of `enable_alloc_after_fork`;
/// - the logger of the `log` crate, if there is one. A logger meets this requirement if it takes
///   its locks only while it holds that of standard output or standard error, because a fork holds
///   both.
#[expect(unsafe_code, reason = "the function has a safety contract")]
pub unsafe fn allow_forks_with_threads() {
    ARE_ALLOWED.store(true, Ordering::Release);
}

/// Checks that a child can allocate memory and write to the log: either this process has no other
/// thread, or the program has called [`allow_forks_with_threads`].
///
/// The result is valid until the calling thread starts another one.
///
/// # Errors
///
/// Fails if neither is the case, or if the number of threads is unknown because the `/proc` of
/// Linux is not mounted.
pub fn check_threads() -> io::Result<()> {
    if ARE_ALLOWED.load(Ordering::Acquire) || !has_other_threads()? {
        return Ok(());
    }
    Err(io::Error::other(
        "this process has several threads, and the program has not called \
         `allow_forks_with_threads`",
    ))
}

/// Returns whether this process has other threads than the calling one.
///
/// # Errors
///
/// Fails if the `/proc` of Linux is not mounted.
pub fn has_other_threads() -> io::Result<bool> {
    system::has_other_threads()
}
