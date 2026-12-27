//! A PCI device of the host with an arbitrary configuration space, and its guest.
#![no_main]
#![cfg(target_os = "linux")]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::passthrough(data));
