//! The global allocator.
//!
//! The allocator of musl returns freed memory to the kernel at once, with a system call each time.
//! A VM start makes over a hundred of these calls.
#![expect(unsafe_code, reason = "the allocator must be prepared for forks")]

use dlmalloc::GlobalDlmalloc;
use kiln_crash_report::ReportingAllocator;

/// The allocator. A failed allocation terminates the process with a report.
#[global_allocator]
static ALLOCATOR: ReportingAllocator<GlobalDlmalloc> = ReportingAllocator(GlobalDlmalloc);

/// Prepares the allocator for forks of this process, which `kiln fork` makes. A child has only the
/// forking thread, and would otherwise deadlock on a lock that another thread held.
pub(crate) fn prepare_for_forks() {
    // SAFETY: `main` makes this call once, before the process has another thread. The documentation
    // of `dlmalloc` also excludes earlier allocations, which the Rust runtime may make. They have
    // no effect: the function only registers handlers for forks, which take the lock.
    unsafe { dlmalloc::enable_alloc_after_fork() };
}
