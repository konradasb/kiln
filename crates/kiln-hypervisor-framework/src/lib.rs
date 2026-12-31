//! The backend of `kiln-hypervisor` for Hypervisor.framework, the hypervisor of macOS.
//!
//! The framework runs vCPUs, maps memory, and emulates the interrupt controller and the timer.
//! Unlike KVM, it leaves the firmware interface (PSCI) to the VMM, and binds each vCPU to the
//! thread that creates it. This crate hides both differences behind the traits.
//!
//! All calls of the framework are in the module `framework`. See decision 0261.
#![deny(unsafe_code)]
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod exception;
mod exits;
mod framework;
mod guest_mappings;
mod hypervisor;
mod interrupt_controller;
mod psci;
mod registers;
mod syndrome;
mod vcpu;
mod vcpu_state;
mod vcpu_states;
mod vm;
mod write_log;

pub use hypervisor::HypervisorFramework;

/// Waits until no other unit test has a VM, because a process can have only one.
#[cfg(test)]
fn only_vm() -> std::sync::MutexGuard<'static, ()> {
    static ONLY_VM: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONLY_VM
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
