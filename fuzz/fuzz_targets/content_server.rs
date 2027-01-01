//! Messages of a VM process to a content server.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::content_server(data));
