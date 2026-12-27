//! A guest that uses the metadata service.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::metadata(data));
