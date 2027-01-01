//! Registers and the counter, before and after the vCPU belongs to a thread.

use std::time::Duration;

use kiln_hypervisor::vcpu_state::RunState;
use kiln_hypervisor::{
    FeatureRegister, FloatingPointRegister, HostFeatures, RegisterId, VcpuClock, VcpuStart,
    counter_frequency,
};
use kiln_hypervisor_framework::HypervisorFramework;

use crate::guest::{DEVICE, Guest, RAM, guest_code, power_off, write};

guest_code! {
    /// Reports registers that the test has set, and changes them.
    fn report_registers() {
        "mov x9, #0x20000000"
        "str x5, [x9]"
        "mov x1, #0x300000"
        "msr cpacr_el1, x1"
        "isb"
        "mrs x1, fpcr"
        "str x1, [x9]"
        "umov x1, v3.d[1]"
        "str x1, [x9]"
        "mrs x1, tpidr_el1"
        "str x1, [x9]"
        "mrs x1, id_aa64pfr1_el1"
        "str x1, [x9]"
        "mrs x1, midr_el1"
        "str x1, [x9]"
        "mov x5, #6"
        "movi v3.16b, #1"
    }

    /// Reports the virtual counter and its frequency.
    fn report_counter() {
        "mov x9, #0x20000000"
        "isb"
        "mrs x0, cntvct_el0"
        "str x0, [x9]"
        "mrs x0, cntfrq_el0"
        "str x0, [x9]"
    }
}

guest_code! {
    /// Reports all feature registers of aarch64, in the order of their encodings.
    fn report_features() {
        "mov x9, #0x20000000"
        "mrs x1, s3_0_c0_c4_0"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c4_1"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c4_2"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c4_3"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c4_4"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c4_5"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c4_6"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c4_7"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c5_0"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c5_1"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c5_2"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c5_3"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c5_4"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c5_5"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c5_6"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c5_7"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c6_0"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c6_1"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c6_2"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c6_3"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c6_4"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c6_5"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c6_6"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c6_7"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c7_0"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c7_1"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c7_2"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c7_3"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c7_4"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c7_5"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c7_6"
        "str x1, [x9]"
        "mrs x1, s3_0_c0_c7_7"
        "str x1, [x9]"
    }
}

/// The second feature register of the processor, which declares SME.
const FEATURES: FeatureRegister = FeatureRegister::new(4, 1);

#[test]
#[ignore = "needs Hypervisor.framework"]
fn registers_are_the_same_before_and_after_the_start() {
    let mut guest = Guest::new(&[report_registers(), power_off()]);
    let x5 = RegisterId::general(5).unwrap();
    let (vector, control) = (
        FloatingPointRegister::Vector(3),
        FloatingPointRegister::Control,
    );
    let ids = [FEATURES.into(), RegisterId::MAIN_ID];
    let features = HypervisorFramework::open().unwrap().vcpu_features(&ids);
    let [(_, processor), (_, model)] = features.unwrap().registers[..] else {
        panic!("a register is missing");
    };
    let vcpu = guest.vcpu();
    vcpu.set_register(x5, 5).unwrap();
    vcpu.set_register(RegisterId::KERNEL_THREAD_POINTER, 9)
        .unwrap();
    vcpu.set_floating_point_register(vector, 8 << 64).unwrap();
    vcpu.set_floating_point_register(control, 1 << 22).unwrap();
    assert_eq!(vcpu.register(x5).unwrap(), 5);
    assert_eq!(vcpu.floating_point_register(vector).unwrap(), 8 << 64);
    assert_eq!(vcpu.register(FEATURES.into()).unwrap(), processor);
    assert_eq!(processor >> 24 & 0xf, 0, "the guest has SME");

    let reported = [5, 1 << 22, 8, 9, processor, model];
    assert_eq!(guest.run(), reported.map(|value| write(DEVICE, value)));
    let vcpu = guest.vcpu();
    assert_eq!(vcpu.register(x5).unwrap(), 6);
    let ones = u128::from_le_bytes([1; 16]);
    assert_eq!(vcpu.floating_point_register(vector).unwrap(), ones);
    assert_eq!(vcpu.floating_point_register(control).unwrap(), 1 << 22);

    vcpu.initialise(VcpuStart::Running).unwrap();
    assert_eq!(vcpu.register(x5).unwrap(), 0);
    assert_eq!(vcpu.floating_point_register(vector).unwrap(), 0);
    assert_eq!(vcpu.register(RegisterId::PROCESSOR_STATE).unwrap(), 0x3c5);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn the_guest_reads_the_same_features_as_the_vmm() {
    let mut guest = Guest::new(&[report_features(), power_off()]);
    let registers = (4..8).flat_map(|crm| (0..8).map(move |op2| FeatureRegister::new(crm, op2)));
    let registers: Vec<RegisterId> = registers.map(RegisterId::from).collect();
    let vcpu = guest.vcpu();
    let known = registers.iter().map(|id| vcpu.register(*id).unwrap());
    let mut known: Vec<_> = known.collect();
    // The guest also sees the system registers of the interrupt controller in `ID_AA64PFR0_EL1`.
    // The framework omits them from the features of the host, because a VM can lack them.
    known[0] |= 1 << 24;
    let known = known.into_iter().map(|value| write(DEVICE, value));
    assert_eq!(guest.run(), known.collect::<Vec<_>>());
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn constant_registers_cannot_change() {
    let mut guest = Guest::new(&[power_off()]);
    let vcpu = guest.vcpu();
    for id in [FEATURES.into(), RegisterId::AFFINITY, RegisterId::MAIN_ID] {
        let value = vcpu.register(id).unwrap();
        vcpu.set_register(id, value).unwrap();
        assert!(vcpu.set_register(id, value ^ 1).is_err());
    }
    assert!(vcpu.set_register(RegisterId::VIRTUAL_COUNTER, 0).is_err());
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn the_counter_continues_from_its_saved_value() {
    let mut guest = Guest::new(&[report_counter(), power_off()]);
    let vm = guest.vm.clone();
    let mut at = vm.clock().unwrap();
    let clock = VcpuClock {
        virtual_counter: 1 << 40,
        physical_counter: None,
    };
    let vcpu = guest.vcpu();
    // The counter has one value at an instant, however long the calls take.
    for _ in 0..1000 {
        at = vm.clock().unwrap();
        vcpu.set_clock(&clock, &at).unwrap();
        assert_eq!(vcpu.clock(&at).unwrap(), clock);
    }

    std::thread::sleep(Duration::from_millis(20));
    let accesses = guest.run();
    let elapsed = guest.vm.clock().unwrap().host_counter - at.host_counter;
    let [crate::guest::Access::Write(DEVICE, value), frequency] = &accesses[..] else {
        panic!("{accesses:?}");
    };
    assert_eq!(*frequency, write(DEVICE, counter_frequency()));
    let counter = u64::from_le_bytes(value.as_slice().try_into().unwrap());
    let ticks = counter - (1 << 40);
    assert!(ticks >= counter_frequency() / 50, "{ticks} ticks");
    assert!(ticks <= elapsed + 1000, "{ticks} of {elapsed} ticks");
    assert_eq!(
        guest.vcpu().register(RegisterId::PROGRAM_COUNTER).unwrap() & !0xfff,
        RAM
    );
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_saved_state_can_be_restored() {
    let mut guest = Guest::new(&[report_registers(), power_off()]);
    let x5 = RegisterId::general(5).unwrap();
    let vector = FloatingPointRegister::Vector(31);
    let vcpu = guest.vcpu();
    // Some registers have constant bits, which the framework reports only from now on.
    vcpu.attach_to_thread().unwrap();
    vcpu.set_register(x5, 5).unwrap();
    vcpu.set_floating_point_register(vector, 7 << 100).unwrap();
    let state = vcpu.state().unwrap();
    assert_eq!(state.run_state, RunState::Running);
    assert_eq!(state.register(x5), Some(5));
    let before = guest.run();

    let vcpu = guest.vcpu();
    assert_ne!(vcpu.state().unwrap(), state);
    vcpu.set_state(&state).unwrap();
    assert_eq!(vcpu.state().unwrap(), state);
    assert_eq!(vcpu.floating_point_register(vector).unwrap(), 7 << 100);
    assert_eq!(guest.run(), before);

    let vcpu = guest.vcpu();
    let mut invalid = state.clone();
    invalid.registers[0].value = [0; 4].as_slice().into();
    vcpu.set_state(&invalid).unwrap_err();
    let mut foreign = state;
    foreign.registers[0].id = RegisterId::VECTOR_LENGTHS;
    vcpu.set_state(&foreign).unwrap_err();
}
