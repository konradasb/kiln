//! A client of the TLS gateway, and its VM.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::tls_gateway(data));
