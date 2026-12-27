//! FUSE requests to a file server.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::file_server(data));
