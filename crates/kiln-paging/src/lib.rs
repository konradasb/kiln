//! Lazy restore of guest memory from snapshot files or a memory server.
//!
//! A restored guest needs little of its memory at first, and some of it never. It therefore runs as
//! soon as its machine exists, and memory is read on the first access.
//!
//! If the memory is in the files of a snapshot, Kiln maps the files ([`map_files`]), and the host
//! kernel does the rest. All guests share the pages that they only read.
//!
//! Otherwise Kiln withholds all memory with content, and provides each piece on the first access by
//! the guest, a device or Kiln itself. The accessing thread waits only for that piece. A piece is a
//! huge page of the host, because the page fault takes long compared with the read. The content
//! comes from files that alternate too often to be mapped ([`LazyMemory`]), or from an external
//! memory server ([`ServedMemory`]).
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod lazy_memory;
mod mapped_files;
mod pieces;
#[cfg(test)]
#[cfg(target_os = "linux")]
mod saved_guest;
mod served_memory;

pub use lazy_memory::LazyMemory;
pub use mapped_files::{Mapped, map_files};
pub use served_memory::{ServedMemory, ServerError, ServerSocket};

/// The reason for the end of a function that provides memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    /// All memory is present.
    Complete,
    /// The caller requested the end.
    Stopped,
}
