//! An untrusted qcow2 image.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::qcow2(data));
