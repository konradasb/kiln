//! The interface for x86-64: registers, `cpuid` and clocks, independent of the hypervisor.
//!
//! Each architecture has a module with the traits [`HostFeatures`], [`VmArchitecture`] and
//! [`VcpuRegisters`], and with the types [`ClockReading`] and [`VcpuClock`]. The common traits
//! build on them. See decision 0112.

mod clocks;
mod hyper_v;
mod pending_events;
mod registers;
pub mod vcpu_state;

use std::time::Duration;

pub use clocks::{ClockReading, VcpuClock};
pub use hyper_v::{HYPER_V_INTERFACE, HYPER_V_SIGNATURE, declares_hyper_v};
pub use registers::{
    ARCH_CAPABILITIES, CpuidLeaf, DescriptorTable, ExtendedRegisters, GeneralRegisters,
    MICROCODE_REVISION, ModelRegister, Segment, SystemRegisters,
};

use crate::HypervisorError;

/// The number of interrupt lines, from line 0, that belong to the pins of the interrupt controller.
/// On x86-64, this is the maximum number of pins of the I/O APIC, which Kiln emulates. KVM reports
/// the end of the interrupts of these lines.
pub const INTERRUPT_PINS: u32 = 24;

/// The processor features that the hypervisor offers on this host.
pub trait HostFeatures {
    /// Returns the `cpuid` leaves with all features that a vCPU can have on this host. Some leaves
    /// describe the host CPU on which this function ran, and must be replaced.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn supported_cpuid(&self) -> Result<Vec<CpuidLeaf>, HypervisorError>;

    /// Checks that a new vCPU can have this TSC frequency.
    ///
    /// # Errors
    ///
    /// Fails if the frequency differs from that of the host, and the processor cannot scale the
    /// counter to it.
    fn check_tsc_khz(&self, khz: u32) -> Result<(), HypervisorError>;

    /// Returns whether vCPUs can have the Hyper-V interface.
    fn offers_hyper_v(&self) -> bool;

    /// Returns the default value of the register `IA32_ARCH_CAPABILITIES` for vCPUs on this host,
    /// or 0 if the register does not exist.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn arch_capabilities(&self) -> Result<u64, HypervisorError>;

    /// Returns the value of the register [`MICROCODE_REVISION`] of this host, or `None` if the
    /// hypervisor does not report it. Guests see a default value otherwise.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn microcode_revision(&self) -> Result<Option<u64>, HypervisorError>;
}

/// The operations on a VM that exist only on x86-64: its paravirtual clock.
pub trait VmArchitecture {
    /// Returns the paravirtual clock of the VM, and the clocks of the host at the same instant.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn clock(&self) -> Result<ClockReading, HypervisorError>;

    /// Sets the paravirtual clock of a restored VM. With `since`, the clock had the value `guest`
    /// at that time of the host wall clock, and the elapsed time is added.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn set_clock(&self, guest: Duration, since: Option<Duration>) -> Result<(), HypervisorError>;
}

/// The processor configuration and the registers of a vCPU.
pub trait VcpuRegisters {
    /// Sets the `cpuid` leaves of the vCPU. The caller must do this before the first run of the
    /// vCPU. If the leaves declare the Hyper-V interface, this function enables it.
    ///
    /// # Errors
    ///
    /// Fails if the number of leaves exceeds the limit of the hypervisor, if the hypervisor
    /// rejects them, or if it does not support the Hyper-V interface.
    fn set_cpuid(&self, leaves: &[CpuidLeaf]) -> Result<(), HypervisorError>;

    /// Checks that the vCPU can have this TSC frequency, without a change of the vCPU. Differences
    /// of up to 250 parts per million are ignored. The caller must do this before
    /// [`set_tsc_khz`](Self::set_tsc_khz).
    ///
    /// # Errors
    ///
    /// Fails if the frequency differs from that of the host, and the processor does not support TSC
    /// scaling. The limits of the scaling are not checked.
    fn check_tsc_khz(&self, khz: u32) -> Result<(), HypervisorError>;

    /// Sets the TSC frequency of the vCPU, for a guest from another host. Differences of up to 250
    /// parts per million are ignored. The caller must do this before the first run of the vCPU.
    ///
    /// # Errors
    ///
    /// Fails if the processor of the host does not support TSC scaling.
    fn set_tsc_khz(&mut self, khz: u32) -> Result<(), HypervisorError>;

    /// Returns the TSC frequency of the vCPU.
    ///
    /// # Errors
    ///
    /// Fails if the host does not know the frequency.
    fn tsc_khz(&self) -> Result<u32, HypervisorError>;

    /// Returns the values of model-specific registers.
    ///
    /// # Errors
    ///
    /// Fails if the vCPU does not have one of the registers.
    fn model_registers(&self, indexes: &[u32]) -> Result<Vec<ModelRegister>, HypervisorError>;

    /// Writes model-specific registers in the given order.
    ///
    /// # Errors
    ///
    /// Fails at the first register that does not exist or whose value is invalid. The registers
    /// before it have then already changed.
    fn set_model_registers(&self, registers: &[ModelRegister]) -> Result<(), HypervisorError>;

    /// Returns the general registers.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn general_registers(&self) -> Result<GeneralRegisters, HypervisorError>;

    /// Writes the general registers.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn set_general_registers(&self, registers: &GeneralRegisters) -> Result<(), HypervisorError>;

    /// Returns the segment and control registers.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn system_registers(&self) -> Result<SystemRegisters, HypervisorError>;

    /// Writes the segment and control registers.
    ///
    /// # Errors
    ///
    /// Fails if the state is invalid for the processor.
    fn set_system_registers(&self, registers: &SystemRegisters) -> Result<(), HypervisorError>;

    /// Returns the floating-point and vector registers.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn extended_registers(&self) -> Result<ExtendedRegisters, HypervisorError>;

    /// Writes the floating-point and vector registers, in the format of
    /// [`ExtendedRegisters::area`].
    ///
    /// # Errors
    ///
    /// Fails if the area has the wrong size, or the hypervisor rejects a value.
    fn set_extended_registers(&self, area: &[u8]) -> Result<(), HypervisorError>;
}
