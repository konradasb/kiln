//! A virtqueue with arbitrary content.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::virtqueue(data));
