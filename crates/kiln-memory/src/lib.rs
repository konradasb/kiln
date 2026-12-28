//! Guest RAM: allocation, layout and bounds-checked access.
//!
//! A guest can change its memory at any time from another vCPU, even between two reads of the same
//! value. This crate therefore never returns a reference to guest memory. Values are copied, and
//! the code that validates a value must use the same copy. The kernel transfers bulk data, at
//! addresses that a [`HostRange`] or [`IoBuffers`] has validated.
//!
//! Only this crate accesses guest memory. All of its unsafe code is in private modules: `mapping`
//! for mappings and their backing files, `device_memory` for registers of devices, `io_buffers`,
//! `write_back` and `joint_sync` for system calls, and `fault_file`, `withheld_memory` and
//! `present_pages` for page tables.
#![cfg(target_os = "linux")]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod backing;
mod device_memory;
mod error;
mod fault_file;
mod guest_memory;
mod host_range;
mod io_buffers;
mod joined_parts;
mod joint_sync;
mod layout;
mod mapping;
mod page_use;
mod plugged_blocks;
mod present_pages;
mod shared_write_log;
mod withheld_memory;
mod write_back;
mod written_pages;

pub use backing::{Backing, ReservedPageSize};
pub use device_memory::DeviceMemory;
pub use error::MemoryError;
pub use guest_memory::{
    AttachedFile, FileAccess, FilePlace, FileToAttach, GuestMemory, MemoryState, PageRun, Repair,
    WrittenRange,
};
pub use host_range::{HostRange, WritableHostRange};
pub use io_buffers::IoBuffers;
pub use joined_parts::fill_small_gaps;
pub use joint_sync::JointSync;
pub use layout::{RamRange, aarch64_layout, pluggable_range, x86_64_layout};
pub use page_use::{PageUse, UsedPages};
pub use plugged_blocks::{PluggableRange, Plugged};
pub use shared_write_log::SharedWriteLog;
pub use withheld_memory::WithheldMemory;
pub use write_back::begin_write_back;
