//! An untrusted VMDK image.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::vmdk(data));
