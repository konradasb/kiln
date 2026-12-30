//! The x86-64 parts of a machine: platform devices, firmware tables, processors and clocks.
//!
//! The rest of the machine uses only the names that this module exports. The module of another
//! architecture defines the same names. See decision 0112.

mod clocks;
mod core_file;
mod debugged_registers;
mod extended_registers;
mod firmware;
mod platform_devices;
mod processors;
mod stolen_time;

pub(super) use kiln_cpu::HostProcessor;
pub(crate) use kiln_cpu::ProcessorDescription;
pub(super) use kiln_memory::x86_64_layout as boot_memory_layout;

pub(super) use clocks::{PauseStart, SavedClocks, StoppedClocks, end_pause};
pub(crate) use core_file::MACHINE;
pub(super) use core_file::registers_of;
pub(super) use debugged_registers::{
    DEBUGGED_ARCHITECTURE, debugged_registers, hardware_slots, set_debugged_registers,
};
pub(super) use firmware::Firmware;
pub use firmware::platform;
pub(super) use platform_devices::{BoardState, PlatformDevices};
pub(super) use processors::{
    GuestProcessors, SavedVcpu, check_counter, check_described, check_host, check_saved,
    guest_address_bits,
};
