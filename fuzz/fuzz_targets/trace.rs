//! A compromised VM process that sends spans, and a client that sends a trace context.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::trace(data));
