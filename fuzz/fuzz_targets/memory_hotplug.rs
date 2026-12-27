//! A driver of the memory device.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| kiln_fuzz::memory_hotplug(data));
