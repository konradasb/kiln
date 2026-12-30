//! Several vCPUs, and their interruption.

use kiln_hypervisor::{RegisterId, VcpuAvailability, VcpuStart, VcpuStop};

use crate::guest::{
    Access, DEVICE, Guest, RAM, Recorder, RunningVcpu, guest_code, power_off, write,
};

guest_code! {
    /// Starts the second vCPU, waits until it is off, and starts it again. Reports all results.
    fn start_second_twice() {
        "mov x9, #0x20000000"
        "mov x19, #2"
        "1:"
        "mov x0, #0xc4000000"
        "add x0, x0, #3"
        "mov x1, #1"
        "mov x2, #0x100000000"
        "add x2, x2, #0x1000"
        "mov x3, x19"
        "hvc #0"
        "str x0, [x9]"
        "2:"
        "mov x0, #0xc4000000"
        "add x0, x0, #4"
        "mov x1, #1"
        "mov x2, #0"
        "hvc #0"
        "cmp x0, #1"
        "b.ne 2b"
        "subs x19, x19, #1"
        "b.ne 1b"
    }

    /// Reports X0, X5 and the affinity, and stops the vCPU.
    fn report_and_stop() {
        "mov x9, #0x20000000"
        "str x0, [x9]"
        "str x5, [x9]"
        "mrs x5, mpidr_el1"
        "str x5, [x9]"
        "mov x0, #0x84000000"
        "add x0, x0, #2"
        "hvc #0"
        "udf #0"
    }

    /// Starts the second vCPU, and reports the result.
    fn start_second() {
        "mov x9, #0x20000000"
        "mov x0, #0xc4000000"
        "add x0, x0, #3"
        "mov x1, #1"
        "mov x2, #0x100000000"
        "hvc #0"
        "str x0, [x9]"
    }

    /// Runs forever.
    fn spin() {
        "b ."
    }

    /// Waits for an interrupt, although none is enabled.
    fn wait_for_interrupt() {
        "1:"
        "wfi"
        "b 1b"
    }
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_vcpu_starts_another_vcpu_twice() {
    let mut guest = Guest::without_interrupt_controller(&[start_second_twice(), power_off()]);
    guest.load(RAM + 0x1000, &[report_and_stop()]);
    let second = guest.vm.create_vcpu(1).unwrap();
    assert!(guest.vm.create_vcpu(1).is_err());
    second.initialise(VcpuStart::PoweredOff).unwrap();
    let affinity = second.register(RegisterId::AFFINITY).unwrap();
    assert_eq!(affinity, 0x8000_0001);
    guest.start_interrupt_controller();

    let first = guest.run_on_thread();
    let second = RunningVcpu::start(second);
    let (stop, accesses) = first.join();
    assert_eq!(stop, VcpuStop::PowerOff);
    assert_eq!(accesses, [write(DEVICE, 0), write(DEVICE, 0)]);
    let (stop, accesses) = second.interrupt();
    assert_eq!(stop, VcpuStop::Interrupted);
    // The second start finds the registers in their state after a reset.
    let expected = [2, 0, affinity, 1, 0, affinity];
    assert_eq!(accesses, expected.map(|value| write(DEVICE, value)));
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_withheld_vcpu_cannot_be_started() {
    let mut guest = Guest::without_interrupt_controller(&[start_second(), power_off()]);
    let mut second = guest.vm.create_vcpu(1).unwrap();
    second.initialise(VcpuStart::PoweredOff).unwrap();
    second.set_availability(VcpuAvailability::Withheld).unwrap();
    guest.start_interrupt_controller();
    let already_on = 4_u64.wrapping_neg();
    assert_eq!(guest.run(), [write(DEVICE, already_on)]);

    second
        .set_availability(VcpuAvailability::Available)
        .unwrap();
    let start = RegisterId::PROGRAM_COUNTER;
    guest.vcpu().set_register(start, RAM).unwrap();
    assert_eq!(guest.run(), [write(DEVICE, 0)]);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_vcpu_can_be_interrupted() {
    for code in [spin(), wait_for_interrupt()] {
        let mut guest = Guest::new(&[code]);
        let result = guest.run_on_thread().interrupt();
        assert_eq!(result, (VcpuStop::Interrupted, vec![]));
    }
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn an_early_interruption_stops_one_run() {
    let mut guest = Guest::new(&[start_second(), power_off()]);
    let vcpu = guest.vcpu();
    let interrupter = vcpu.attach_to_thread().unwrap();
    interrupter.interrupt().unwrap();
    let devices = Recorder::default();
    assert_eq!(vcpu.run(&devices).unwrap(), VcpuStop::Interrupted);
    assert_eq!(devices.into_accesses(), []);
    let invalid_parameters = 2_u64.wrapping_neg();
    assert_eq!(guest.run(), [write(DEVICE, invalid_parameters)]);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_vcpu_can_be_dropped_in_another_thread() {
    for _ in 0..20 {
        let mut guest = Guest::new(&[power_off()]);
        let mut vcpu = guest.vcpu.take().unwrap();
        let thread = std::thread::spawn(move || {
            let devices = Recorder::default();
            let stop = vcpu.run(&devices).unwrap();
            (vcpu, stop, devices.into_accesses())
        });
        let (mut vcpu, stop, accesses) = thread.join().unwrap();
        assert_eq!((stop, accesses), (VcpuStop::PowerOff, Vec::<Access>::new()));
        assert!(vcpu.run(&Recorder::default()).is_err());
        assert!(vcpu.register(RegisterId::X0).is_err());
    }
}
