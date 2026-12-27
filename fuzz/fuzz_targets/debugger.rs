//! A debugger of a guest kernel.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::debugger(data));
