//! Messages from an untrusted guest agent.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::guest_agent(data));
