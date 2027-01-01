//! Platform devices: serial port, real-time clocks, ACPI timer, power button, power control, i8042,
//! pvpanic and the hotplug of PCI devices.
//!
//! The guest can read and write the registers in any order and with any width, so no access can
//! fail, block or allocate memory without bound.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod acpi_timer;
mod clock;
mod efi_clock;
mod keyboard_controller;
mod output_buffer;
mod panic_device;
mod power_control;
mod prime_cell;
mod processor_controller;
mod registers;
mod serial;
mod slot_controller;

pub use acpi_timer::AcpiTimer;
pub use clock::{Clock, ClockState};
pub use efi_clock::EfiClock;
pub use keyboard_controller::{KeyboardController, ResetLine};
pub use output_buffer::{OutputBuffer, TakenOutput};
pub use panic_device::{PanicDevice, PanicListener};
pub use power_control::{PowerControl, PowerSwitch};
pub use prime_cell::{PowerButton, PowerButtonState, PrimeCellClock};
pub use processor_controller::{ProcessorController, ProcessorControllerState, RemovalObserver};
pub use serial::{InterruptLine, Serial, SerialPeer, SerialState};
pub use slot_controller::{EjectObserver, SlotController, SlotControllerState, SlotSet};
