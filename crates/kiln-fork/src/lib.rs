//! Process fork for live VM forks, with an explicit list of what the child inherits.
//!
//! `fork` duplicates a process, and shares its memory copy-on-write. This makes the fork of a VM
//! fast, but the child has only the thread that called `fork`. Values that belong to other threads
//! are still in its memory, and dropping one of them would wait for its thread forever. The child
//! therefore never returns to the caller. It runs one function and exits, and leaves all other
//! values of the parent unused in memory.
//!
//! The child closes all files that it was not given explicitly. The kernel releases a vCPU, a tap
//! device or a socket only when no process has it open. An inherited file would keep them alive
//! after the parent has closed them.
//!
//! On macOS, only processes without a VM can be a fork, such as the file server of a shared
//! directory. The hypervisor does not give the child access to the VM of its parent.
//!
//! A server process that is forked from a VM also serves the forks of the VM. [`SharedOpenFiles`]
//! divides its open files among them.
#![deny(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]

#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "no safe library closes a range of files")]
mod linux;
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "no safe library provides these functions")]
mod macos;
mod open_files;
#[expect(unsafe_code, reason = "no safe library provides these functions")]
mod process;
mod threads;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

pub use open_files::{Branch, Purpose, SharedOpenFiles, Usage};
pub use process::{forget_children, fork, remember_children};
pub use threads::{allow_forks_with_threads, check_threads, has_other_threads};
