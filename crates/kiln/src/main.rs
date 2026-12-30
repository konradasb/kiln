//! Kiln virtual machine monitor for KVM and Hypervisor.framework.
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

#[expect(unsafe_code, reason = "the process forks itself")]
fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    allocator::prepare_for_forks();
    // SAFETY: the allocator has just been prepared for forks, and this is the only thread.
    unsafe { kiln_command_line::run() }
}
