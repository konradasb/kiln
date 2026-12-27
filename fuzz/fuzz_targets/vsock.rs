//! A vsock driver, and host programs.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::vsock(data));
