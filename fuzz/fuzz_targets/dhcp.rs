//! A guest that asks for its address.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::dhcp(data));
