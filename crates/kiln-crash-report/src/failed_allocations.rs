//! An allocator that reports failed allocations.
//!
//! The standard library reports a failed allocation and then aborts, and has no stable hook to
//! replace this. Neither step works in a confined thread:
//!
//! - The report takes a lock, may block on a full pipe, and opens files if `RUST_BACKTRACE` is set.
//! - The abort sends a signal. The seccomp filter kills the process for that, and the journal of
//!   the host has a violation that no guest caused.

use std::alloc::{GlobalAlloc, Layout};

use crate::ENDED_BY_ABORT;
use crate::message::Message;
use crate::signals;

/// The advice in the report.
const ADVICE: &str = "free memory on the host, or raise the memory limit of the process";

/// An allocator that reports a failed allocation and terminates the process with the exit code 134,
/// as [`report_crashes`](crate::report_crashes) does for a panic.
///
/// Fallible allocations, such as [`Vec::try_reserve`], terminate the process too, because an
/// allocator cannot distinguish them. The standard library uses them to read whole files, so a file
/// of unknown size must be read with a limit.
#[derive(Debug)]
pub struct ReportingAllocator<A>(pub A);

// SAFETY: every call goes to the inner allocator with the same arguments, and returns the result of
// that allocator. `require` neither allocates nor unwinds.
unsafe impl<A: GlobalAlloc> GlobalAlloc for ReportingAllocator<A> {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds the contract of this method, which is the same.
        require(unsafe { self.0.alloc(layout) }, layout.size())
    }

    #[inline]
    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds the contract, and the inner allocator returned `memory`.
        unsafe { self.0.dealloc(memory, layout) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds the contract of this method, which is the same.
        require(unsafe { self.0.alloc_zeroed(layout) }, layout.size())
    }

    #[inline]
    unsafe fn realloc(&self, memory: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller upholds the contract, and the inner allocator returned `memory`.
        require(unsafe { self.0.realloc(memory, layout, size) }, size)
    }
}

/// Returns the memory, or reports the failure if the pointer is null.
#[inline]
fn require(memory: *mut u8, size: usize) -> *mut u8 {
    if memory.is_null() {
        end_after_failure(size);
    }
    memory
}

/// Reports a failed allocation of this many bytes, and terminates the process.
#[cold]
#[inline(never)]
fn end_after_failure(size: usize) -> ! {
    let mut message = Message::new();
    message.add(format_args!(
        "Kiln ended: an allocation of {size} bytes failed, in the thread "
    ));
    message.add_thread(&signals::thread_name());
    signals::write(message.finish(ADVICE));
    signals::end(ENDED_BY_ABORT)
}

#[cfg(test)]
mod tests {
    use std::alloc::System;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// An allocator that counts the bytes in use.
    #[derive(Default)]
    struct Counting(AtomicUsize);

    // SAFETY: every call goes to the allocator of the system with the same arguments. The methods
    // without an implementation call these two.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            self.0.fetch_add(layout.size(), Ordering::Relaxed);
            // SAFETY: the caller upholds the contract.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
            self.0.fetch_sub(layout.size(), Ordering::Relaxed);
            // SAFETY: the caller upholds the contract.
            unsafe { System.dealloc(memory, layout) }
        }
    }

    #[test]
    fn freed_memory_returns_to_the_inner_allocator() {
        let allocator = ReportingAllocator(Counting::default());
        let small = Layout::from_size_align(100, 8).unwrap();
        let large = Layout::from_size_align(200, 8).unwrap();
        let in_use = || allocator.0.0.load(Ordering::Relaxed);
        // SAFETY: the sizes are not zero, and each pointer is freed once, with its last layout.
        unsafe {
            let memory = allocator.alloc(small);
            let zeros = allocator.alloc_zeroed(small);
            let memory = allocator.realloc(memory, small, large.size());
            assert_eq!(in_use(), 300);
            allocator.dealloc(memory, large);
            allocator.dealloc(zeros, small);
        }
        assert_eq!(in_use(), 0);
    }
}
