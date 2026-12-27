//! A guest that looks up names through the egress filter.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::packet_filter(data));
