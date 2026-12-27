//! Release and advance mapping of the memory of program code.
//!
//! When a program accesses a page of its file, Linux also maps the surrounding 64 KiB that are in
//! the page cache. After the start of a VM, nearly the whole program is therefore mapped, including
//! code that never ran.
//!
//! The pages stay in the page cache, which all processes of the program share. The host saves
//! little memory with many VMs, but it can reclaim unmapped pages more easily. The mapped memory of
//! a VM process also no longer grows with each feature of the program.
//!
//! An idle server does the opposite: it maps its program in advance, so that the first request causes
//! no page faults in code that has not run before.
#![cfg(target_os = "linux")]
#![deny(unsafe_code)]

#[expect(unsafe_code, reason = "no safe library provides these functions")]
mod mapped_file;

pub use mapped_file::{map_ahead, unmap_unused};
