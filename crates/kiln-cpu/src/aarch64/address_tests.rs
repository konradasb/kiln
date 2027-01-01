//! Tests of the limit for physical addresses, which need no vCPU.

use super::*;

/// The number of feature registers of a hypervisor.
const REGISTER_COUNT: usize = 192;

/// Returns a processor with addresses of 40 bits, whose registers all have these writable bits.
fn host(writable: u64) -> HostProcessor {
    let mut registers = FeatureRegisters([0; ArmIdRegister::ALL.len()]);
    for (register, value) in registers.iter_mut() {
        *value = u64::from(register == ArmIdRegister::Memory0) * 2;
    }
    HostProcessor {
        offered: ProcessorFeatures {
            main_id: MainId::new(1),
            registers,
        },
        writable: WritableFeatures::new([writable; REGISTER_COUNT]),
    }
}

/// Returns a profile with physical addresses of this many bits.
fn profile(bits: u32) -> CpuProfile {
    CpuProfile {
        architecture: CpuArchitecture::Aarch64,
        address_bits: Some(bits),
        ..CpuProfile::default()
    }
}

#[test]
fn addresses_are_limited_to_those_of_the_profile() {
    let changes = |bits| host(u64::MAX).limited_to(&profile(bits)).unwrap().changes;
    assert_eq!(changes(36), [(ArmIdRegister::Memory0, 1)]);
    // The sizes have steps.
    assert_eq!(changes(39), [(ArmIdRegister::Memory0, 1)]);
    assert_eq!(changes(40), []);
}

#[test]
fn a_hypervisor_that_cannot_limit_addresses_refuses_shorter_ones() {
    let host = host(0);
    assert_eq!(host.limited_to(&profile(40)).unwrap().changes, []);
    let error = host.limited_to(&profile(36)).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the hypervisor of this host cannot limit physical addresses from 40 to 36 bits"
    );
}
