//! Kiln virtual machine monitor for KVM.
//!
//! The program is both the VMM and the client: a `kiln` process runs one VM, or manages the VMs of
//! other processes.
//!
//! This crate contains only the entry point and the allocator, because its optimization level
//! determines the passes of the link-time optimization for the complete program. The command line
//! is a separate crate that is optimized for size. See decision 0045.
#![deny(unsafe_code)]

#[cfg(target_os = "linux")]
mod allocator;

use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    allocator::prepare_for_forks();
    kiln_command_line::run()
}
