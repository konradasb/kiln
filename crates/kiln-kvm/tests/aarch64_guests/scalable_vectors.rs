//! Tests of the scalable vector extension (SVE). Without SVE on the host, they only check that the
//! vCPUs lack it.

use std::arch::is_aarch64_feature_detected;

use kiln_hypervisor::{FeatureRegister, Hypervisor, Vcpu, VcpuStart, VcpuState};
use kiln_kvm::Kvm;

use super::guest::{Guest, POWER_OFF, write};
use super::{DEVICE, ECHO, run_to_pause};

/// `ID_AA64PFR0_EL1`, whose bits 32 to 35 describe SVE.
const PROCESSOR_FEATURES: FeatureRegister = FeatureRegister::new(4, 0);

/// Writes 1, 2, 3 and so on to the bytes of a vector.
const FILL_VECTOR: &[u32] = &[
    0xd2a0_0660, // mov x0, 0x330000
    0xd518_1040, // msr cpacr_el1, x0 (permits vector instructions)
    0xd503_3fdf, // isb
    0xd280_01e0, // mov x0, 15
    0xd518_1200, // msr zcr_el1, x0 (selects the longest vectors)
    0xd503_3fdf, // isb
    0x0421_4020, // index z0.b, 1, 1
];

/// Writes the length of a vector in bytes and the sum of the bytes of the vector to the device.
const REPORT_VECTOR: &[u32] = &[
    0x04bf_5020, // rdvl x0, 1
    0xf900_0120, // str x0, [x9]
    0x2518_e3e0, // ptrue p0.b
    0x0401_2000, // uaddv d0, p0, z0.b
    0x9e66_0000, // fmov x0, d0
    0xf900_0120, // str x0, [x9]
];

/// Returns a vCPU of a new VM.
fn vcpu(has_vectors: bool) -> Box<dyn Vcpu> {
    let vm = Kvm::open().unwrap().create_vm().unwrap();
    if !has_vectors {
        vm.hide_scalable_vectors();
    }
    let vcpu = vm.create_vcpu(0).unwrap();
    vcpu.initialise(VcpuStart::Running).unwrap();
    vcpu
}

/// Returns whether the feature register of the vCPU contains SVE.
fn describes_vectors(vcpu: &dyn Vcpu) -> bool {
    let features = vcpu.register(PROCESSOR_FEATURES.into()).unwrap();
    features >> 32 & 0xf != 0
}

#[test]
#[ignore = "needs a lab host"]
fn a_vcpu_has_the_vectors_of_the_host_unless_they_are_hidden() {
    let host = is_aarch64_feature_detected!("sve");
    println!("SVE on this host: {host}");
    let complete = vcpu(true);
    assert_eq!(describes_vectors(&*complete), host);
    let state = complete.state().unwrap();
    assert_eq!(state.has_scalable_vectors(), host);

    let limited = vcpu(false);
    assert!(!describes_vectors(&*limited));
    assert!(!limited.state().unwrap().has_scalable_vectors());
    assert_eq!(limited.set_state(&state).is_err(), host);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vector_is_part_of_the_state() {
    if !is_aarch64_feature_detected!("sve") {
        return;
    }
    let code = &[FILL_VECTOR, ECHO, REPORT_VECTOR, POWER_OFF];
    let mut source = Guest::new(code);
    source.vcpu = run_to_pause(source.vcpu);
    let state = serde_json::to_string(&source.vcpu.state().unwrap()).unwrap();
    let state: VcpuState = serde_json::from_str(&state).unwrap();
    let mut copy = Guest::new(code);
    copy.vcpu.set_state(&state).unwrap();
    for guest in [&mut copy, &mut source] {
        let accesses = guest.run();
        let length = (16_u64..=256)
            .step_by(16)
            .find(|length| accesses.get(1) == Some(&write(DEVICE, *length)))
            .unwrap();
        println!("vectors of {length} bytes");
        // The bytes wrap around after 255, and the sum of all possible values is 32,640.
        let sum = if length == 256 {
            32_640
        } else {
            length * (length + 1) / 2
        };
        let expected = [
            write(DEVICE, 0x5b),
            write(DEVICE, length),
            write(DEVICE, sum),
        ];
        assert_eq!(accesses, expected);
    }
}
