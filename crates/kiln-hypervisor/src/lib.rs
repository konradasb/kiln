//! Hypervisor traits for VMs and vCPUs, and their KVM backend.
//!
//! The other crates use only the traits. A [`Hypervisor`] creates a [`Vm`], and a [`Vm`] creates
//! each [`Vcpu`]. The traits use terms such as guest memory, doorbells and interrupts instead of
//! KVM structures, so that other backends are possible.
//!
//! The traits are used as trait objects. The dynamic calls occur only after a vCPU has left the
//! guest, which costs hundreds of times more than the call.
#![cfg(target_os = "linux")]

#[cfg(target_arch = "aarch64")]
mod aarch64;
mod debugging;
mod device_memory_controller;
mod doorbell_controller;
mod error;
mod hypervisor;
mod interrupt_controller;
mod kvm;
mod pluggable_memory_controller;
mod read_only_memory_controller;
mod signals;
mod statistics;
mod vcpu;
mod vm;
#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "aarch64")]
pub use aarch64::{
    ClockReading, FeatureRegister, FloatingPointRegister, GicAddresses, HostFeatures,
    INTERRUPT_PINS, RegisterId, VcpuClock, VcpuRegisters, VcpuStart, VmArchitecture,
    counter_frequency, vcpu_affinity,
};
pub use debugging::Debugging;
pub use device_memory_controller::DeviceMemoryController;
pub use doorbell_controller::DoorbellController;
pub use error::HypervisorError;
pub use hypervisor::Hypervisor;
pub use interrupt_controller::InterruptController;
#[cfg(target_arch = "aarch64")]
pub use kvm::{InterruptControllerState, WritableFeatures};
pub use kvm::{Kvm, VcpuInterrupter, VcpuState};
pub use pluggable_memory_controller::PluggableMemoryController;
pub use read_only_memory_controller::ReadOnlyMemoryController;
pub use signals::{
    Doorbell, DoorbellAddress, DoorbellValue, Gsi, InterruptMessage, InterruptRoute,
};
pub use statistics::{Statistic, StatisticValue, StatisticsSource};
pub use vcpu::{DeviceAccess, Vcpu, VcpuAvailability, VcpuStop};
pub use vm::Vm;
#[cfg(target_arch = "x86_64")]
pub use x86_64::{
    ARCH_CAPABILITIES, ClockReading, CpuidLeaf, DescriptorTable, ExtendedRegisters,
    GeneralRegisters, HYPER_V_INTERFACE, HYPER_V_SIGNATURE, HostFeatures, INTERRUPT_PINS,
    MICROCODE_REVISION, ModelRegister, Segment, SystemRegisters, VcpuClock, VcpuRegisters,
    VmArchitecture, declares_hyper_v,
};
