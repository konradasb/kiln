//! A guest that accesses arbitrary ports and addresses.
#![no_main]
#![cfg(target_os = "linux")]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::registers(data));
