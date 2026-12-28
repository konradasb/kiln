//! The permission to fork this process while it has several threads.
//!
//! The tests run in parallel threads, and create VMs with file servers and ring servers, which are
//! forks. The test harness cannot run a function before all tests. The C library therefore calls
//! one before `main`.
#![expect(unsafe_code, reason = "only the program can allow forks")]

use kiln_vmm::allow_forks_with_threads;

/// An entry of the list of functions that the C library calls at the start of a program.
#[used]
// SAFETY: the section contains pointers to functions. The function only sets a flag, which requires
// neither the Rust runtime nor another initialization.
#[unsafe(link_section = ".init_array")]
static AT_START: extern "C" fn() = allow_forks;

/// Allows the forks.
extern "C" fn allow_forks() {
    // SAFETY: the tests use the allocator of musl, which supports forks, and no logger.
    unsafe { allow_forks_with_threads() };
}
