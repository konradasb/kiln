//! The interface for aarch64: registers, clocks and the interrupt controller, independent of the
//! hypervisor.
//!
//! This module has the same purpose as that for x86-64: it defines the traits [`HostFeatures`],
//! [`VmArchitecture`] and [`VcpuRegisters`], and the types [`ClockReading`] and [`VcpuClock`]. See
//! decision 0112.

mod clocks;
mod interrupt_controller;
pub mod interrupt_controller_state;
mod register_id;
mod vcpu_affinity;
pub mod vcpu_state;
mod writable_features;

pub(crate) use clocks::host_counter;
pub use clocks::{ClockReading, VcpuClock, counter_frequency};
pub use interrupt_controller::{GicAddresses, MessageController};
pub use register_id::{FeatureRegister, RegisterId};
pub use vcpu_affinity::vcpu_affinity;
pub use writable_features::{VcpuFeatures, WritableFeatures};

use std::fmt::Debug;

use self::interrupt_controller_state::InterruptControllerState;
use crate::HypervisorError;

/// The number of interrupt lines, from line 0, that belong to the pins of the interrupt controller.
/// On aarch64, line 0 is the first shared peripheral interrupt (SPI), whose interrupt ID is 32. A
/// signal of the event that is connected to such a line raises an edge-triggered interrupt.
pub const INTERRUPT_PINS: u32 = 32;

/// The processor features that the hypervisor offers on this host.
pub trait HostFeatures {
    /// Returns the size of guest addresses in bits.
    fn guest_address_bits(&self) -> u32;

    /// Returns the values that these registers have in a new vCPU without restrictions, and the
    /// features that the VMM can hide.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor does not have one of the registers, or cannot create the temporary
    /// vCPU that it needs.
    fn vcpu_features(&self, registers: &[RegisterId]) -> Result<VcpuFeatures, HypervisorError>;

    /// Returns the part of the interrupt controller that receives message-signalled interrupts.
    fn message_controller(&self) -> MessageController;
}

/// Saves and restores the interrupt controller. This is an optional part of a [`Vm`](crate::Vm).
pub trait SavableInterruptController: Debug + Send + Sync {
    /// Returns the state of the interrupt controller. The tables of the ITS and the pending
    /// message-signalled interrupts are part of the state, and this method writes them to the guest
    /// memory. No vCPU may run.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU is running, or if the guest has specified invalid addresses for the tables.
    fn save_interrupt_controller(&self) -> Result<InterruptControllerState, HypervisorError>;

    /// Sets the state of a started interrupt controller. The guest memory must have its contents
    /// from the time of the save. No vCPU may run.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU is running, or if the state is invalid or incompatible with this host.
    fn restore_interrupt_controller(
        &self,
        state: &InterruptControllerState,
    ) -> Result<(), HypervisorError>;
}

/// The operations on a VM that exist only on aarch64: its clock, and its interrupt controller.
pub trait VmArchitecture {
    /// Returns the clocks of the host.
    ///
    /// # Errors
    ///
    /// Never fails on aarch64.
    fn clock(&self) -> Result<ClockReading, HypervisorError>;

    /// Places the interrupt controller in the guest address space, and starts it. It is a `GICv3`
    /// with the message controller of [`HostFeatures::message_controller`]. The caller must have
    /// created all vCPUs, and must call this method before the first vCPU runs and before the first
    /// interrupt is connected.
    ///
    /// # Errors
    ///
    /// Fails if the addresses overlap or are misaligned, or if the interrupt controller has already
    /// been started.
    fn start_interrupt_controller(&self, addresses: &GicAddresses) -> Result<(), HypervisorError>;

    /// Returns the access to the state of the interrupt controller, if the hypervisor offers it.
    /// Snapshots require it.
    fn savable_interrupt_controller(&self) -> Option<&dyn SavableInterruptController>;

    /// Returns whether the guest has enabled the interrupt of a pin. No vCPU may run.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU is running.
    fn is_interrupt_enabled(&self, pin: u32) -> Result<bool, HypervisorError>;

    /// Resets a started interrupt controller for a reboot of the guest. No vCPU may run.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU is running.
    fn reset_interrupt_controller(&self) -> Result<(), HypervisorError>;

    /// Creates the vCPUs without the scalable vector extension (SVE), which they otherwise have if
    /// the host supports it. The caller must do this before the initialisation of the first vCPU.
    fn hide_scalable_vectors(&self);

    /// Returns the bits of the feature registers that [`VcpuRegisters::set_register`] can change
    /// before the first vCPU runs. All vCPUs of a VM share these registers.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn writable_features(&self) -> Result<WritableFeatures, HypervisorError>;
}

/// The initial run state of a vCPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VcpuStart {
    /// The vCPU executes instructions as soon as it runs.
    Running,
    /// The vCPU waits until another vCPU starts it through PSCI.
    PoweredOff,
}

/// A floating-point register.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FloatingPointRegister {
    /// A vector register, V0 to V31, with 128 bits.
    Vector(u8),
    /// The status register FPSR.
    Status,
    /// The control register FPCR.
    Control,
}

/// The registers of a vCPU.
pub trait VcpuRegisters {
    /// Sets all registers to their values after a processor reset. The caller must do this before
    /// any other use of the vCPU.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn initialise(&self, start: VcpuStart) -> Result<(), HypervisorError>;

    /// Returns the value of a 64-bit register.
    ///
    /// # Errors
    ///
    /// Fails if the vCPU does not have this register, or if the register has another size.
    fn register(&self, id: RegisterId) -> Result<u64, HypervisorError>;

    /// Writes a 64-bit register.
    ///
    /// # Errors
    ///
    /// Fails if the vCPU does not have this register, if the register has another size, or if the
    /// value is invalid.
    fn set_register(&self, id: RegisterId, value: u64) -> Result<(), HypervisorError>;

    /// Returns the value of a floating-point register.
    ///
    /// # Errors
    ///
    /// Fails if the vCPU does not have this register.
    fn floating_point_register(
        &self,
        register: FloatingPointRegister,
    ) -> Result<u128, HypervisorError>;

    /// Writes a floating-point register. With SVE, the upper part of a longer vector register does
    /// not change.
    ///
    /// # Errors
    ///
    /// Fails if the vCPU does not have this register, or if the value is invalid.
    fn set_floating_point_register(
        &self,
        register: FloatingPointRegister,
        value: u128,
    ) -> Result<(), HypervisorError>;
}
