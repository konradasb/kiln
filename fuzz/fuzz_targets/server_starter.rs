//! The messages of VMs to the process that starts their file servers.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::server_starter(data));
