//! Tests with minimal guests on Hypervisor.framework. Each guest consists of a few instructions
//! that run without page tables.
//!
//! A guest reports its results with writes to a device, and ends with a PSCI call. The tests need a
//! Mac with macOS 26, and a signature that `lab/mac-hypervisor/run-signed` creates:
//!
//! ```bash
//! cargo test -p kiln-hypervisor-framework -- --ignored
//! ```
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod debugging;
mod devices;
mod guest;
mod hostile_guests;
mod interrupts;
mod memory;
mod registers;
mod snapshots;
mod vcpus;
mod written_pages;
