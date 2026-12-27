//! A kernel, an initramfs and a command line.
#![no_main]
#![cfg(target_os = "linux")]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::kernel(data));
