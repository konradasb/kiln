//! The back end of a vhost-user device, and its driver.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::vhost_user(data));
