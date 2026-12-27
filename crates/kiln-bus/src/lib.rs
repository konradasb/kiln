//! Dispatch of guest MMIO and port I/O to devices.
//!
//! A guest accesses its devices at memory addresses and at I/O ports. Each of the two address
//! spaces is a [`Bus`]. A device receives offsets into its own range, and only accesses that are
//! entirely within the range.
//!
//! The bus is not on the fast path. The hypervisor converts the doorbells of virtqueues into events
//! itself, so a bus is used mainly while drivers initialise their devices.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod bus;

pub use bus::{Bus, BusDevice, BusError, BusRange};
