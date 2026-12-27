//! A driver and a file server of a shared directory.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::shared_directory(data));
