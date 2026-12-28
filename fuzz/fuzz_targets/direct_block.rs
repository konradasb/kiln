//! A block driver of a disk with direct I/O.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::direct_block(data));
