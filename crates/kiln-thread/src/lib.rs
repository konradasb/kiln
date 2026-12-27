//! Threads with small stacks and configurable time slices.
//!
//! By default, Rust allocates a 2 MiB stack for each thread. If transparent huge pages are enabled
//! on the host, Linux backs the whole stack with one huge page when the thread first uses it. Each
//! thread then costs 2 MiB of host memory, and 0.4 ms to clear the page. A stack smaller than a
//! huge page is backed by 4 KiB pages.
#![deny(unsafe_code)]

mod idle_thread;
#[cfg(target_os = "linux")]
#[expect(
    unsafe_code,
    reason = "no safe library reads the CPU clock of another thread"
)]
mod processor_time;
#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "no safe library has these system calls")]
mod time_slices;

use std::thread::Builder;

pub use idle_thread::IdleThread;
#[cfg(target_os = "linux")]
pub use processor_time::{processor_time_of_process, processor_time_of_thread};
#[cfg(target_os = "linux")]
pub use time_slices::{ChosenThreads, LongTimeSlices, request_normal_time_slices};

/// The size of a stack, which is far more than any thread of Kiln uses.
const STACK_SIZE: usize = 512 << 10;

/// Returns a builder for a thread with this name and a small stack.
pub fn thread(name: impl Into<String>) -> Builder {
    Builder::new().name(name.into()).stack_size(STACK_SIZE)
}

#[cfg(test)]
mod tests {
    use std::thread::current;

    use super::*;

    #[test]
    fn a_thread_has_its_name() {
        let started = thread("worker").spawn(|| current().name().map(str::to_owned));
        let name = started.unwrap().join().unwrap();
        assert_eq!(name.as_deref(), Some("worker"));
    }
}
