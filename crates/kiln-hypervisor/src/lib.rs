//! Hypervisor traits for VMs and vCPUs.
//!
//! A [`Hypervisor`] creates a [`Vm`], and a [`Vm`] creates each [`Vcpu`]. The traits use terms such
//! as guest memory, doorbells and interrupts instead of the structures of a hypervisor. The crates
//! `kiln-kvm` and `kiln-hypervisor-framework` implement them.
//!
//! The traits are used as trait objects. The dynamic calls occur only after a vCPU has left the
//! guest, which costs hundreds of times more than the call.
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]

#[cfg(target_arch = "aarch64")]
mod aarch64;
mod debugging;
mod device_memory_controller;
mod doorbell_controller;
mod error;
mod host_device_controller;
mod hypervisor;
mod interrupt_controller;
mod pluggable_memory_controller;
mod read_only_memory_controller;
mod signals;
mod statistics;
mod vcpu;
mod vm;
mod written_page_recorder;
#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "aarch64")]
pub use aarch64::{
    ClockReading, FeatureRegister, FloatingPointRegister, GicAddresses, HostFeatures,
    INTERRUPT_PINS, MessageController, RegisterId, SavableInterruptController, VcpuClock,
    VcpuFeatures, VcpuRegisters, VcpuStart, VmArchitecture, WritableFeatures, counter_frequency,
    host_counter, interrupt_controller_state, interrupt_controller_state::InterruptControllerState,
    vcpu_affinity, vcpu_state, vcpu_state::VcpuState,
};
pub use debugging::Debugging;
pub use device_memory_controller::DeviceMemoryController;
pub use doorbell_controller::DoorbellController;
pub use error::HypervisorError;
pub use host_device_controller::HostDeviceController;
pub use hypervisor::Hypervisor;
pub use interrupt_controller::{InterruptController, InterruptLineController};
#[cfg(target_os = "macos")]
pub use kiln_event::Event;
pub use pluggable_memory_controller::PluggableMemoryController;
pub use read_only_memory_controller::ReadOnlyMemoryController;
pub use signals::{
    Doorbell, DoorbellAddress, DoorbellValue, Gsi, InterruptMessage, InterruptRoute,
};
pub use statistics::{Statistic, StatisticValue, StatisticsSource};
pub use vcpu::{DeviceAccess, Vcpu, VcpuAvailability, VcpuInterrupter, VcpuStop};
pub use vm::Vm;
#[cfg(target_os = "linux")]
pub use vmm_sys_util::eventfd::EventFd as Event;
pub use written_page_recorder::WrittenPageRecorder;
#[cfg(target_arch = "x86_64")]
pub use x86_64::{
    ARCH_CAPABILITIES, ClockReading, CpuidLeaf, DescriptorTable, ExtendedRegisters,
    GeneralRegisters, HYPER_V_INTERFACE, HYPER_V_SIGNATURE, HostFeatures, INTERRUPT_PINS,
    MICROCODE_REVISION, ModelRegister, Segment, SystemRegisters, VcpuClock, VcpuRegisters,
    VmArchitecture, declares_hyper_v, vcpu_state, vcpu_state::VcpuState,
};
