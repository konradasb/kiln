//! A restore of a machine from an untrusted state.
#![no_main]
#![cfg(target_os = "linux")]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::machine_state(data));
