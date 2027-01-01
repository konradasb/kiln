//! Guest RAM: allocation, layout and bounds-checked access.
//!
//! A guest can change its memory at any time from another vCPU, even between two reads of the same
//! value. This crate therefore never returns a reference to guest memory. Values are copied, and
//! the code that validates a value must use the same copy. The kernel transfers bulk data, at
//! addresses that a [`HostRange`] or [`IoBuffers`] has validated.
//!
//! Only this crate accesses guest memory. All of its unsafe code is in private modules: `mapping`
//! for mappings and their backing files, `host` for advice to the kernel, `device_memory` for
//! registers of devices, `io_buffers`, `write_back` and `joint_sync` for system calls, and
//! `fault_file`, `withheld_memory` and `present_pages` for page tables.
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

#[cfg(target_os = "macos")]
mod absent;
mod address_range;
mod backing;
mod data_search;
mod device_memory;
mod error;
#[cfg(target_os = "linux")]
mod fault_file;
mod guest_memory;
mod host;
mod host_range;
mod io_buffers;
mod joined_parts;
#[cfg(target_os = "linux")]
mod joint_sync;
mod layout;
mod mapping;
#[cfg(target_os = "linux")]
mod page_use;
mod plugged_blocks;
mod present_pages;
mod shared_write_log;
#[cfg(target_os = "linux")]
mod withheld_memory;
#[cfg(target_os = "linux")]
mod write_back;
mod written_pages;

#[cfg(target_os = "macos")]
pub use absent::{
    JointSync, PageUse, UsedPages, WithheldMemory, begin_write_back, check_write_back,
};
pub use backing::{Backing, ReservedPageSize};
pub use data_search::DataSearch;
pub use device_memory::DeviceMemory;
pub use error::MemoryError;
#[cfg(target_os = "macos")]
pub use guest_memory::SentMemory;
pub use guest_memory::{
    AttachedFile, FileAccess, FilePlace, FileToAttach, GuestMemory, HostPages, MemoryState,
    PageRun, Repair, WrittenRange,
};
pub use host_range::HostRange;
pub use io_buffers::IoBuffers;
pub use joined_parts::fill_small_gaps;
#[cfg(target_os = "linux")]
pub use joint_sync::JointSync;
pub use layout::{RamRange, aarch64_layout, pluggable_range, x86_64_layout};
#[cfg(target_os = "linux")]
pub use page_use::{PageUse, UsedPages};
pub use plugged_blocks::{PluggableRange, Plugged};
pub use shared_write_log::SharedWriteLog;
#[cfg(target_os = "linux")]
pub use withheld_memory::WithheldMemory;
#[cfg(target_os = "linux")]
pub use write_back::{begin_write_back, check_write_back};
