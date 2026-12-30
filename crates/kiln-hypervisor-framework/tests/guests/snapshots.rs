//! Guests that continue in a new VM.

use std::thread;
use std::time::Duration;

use kiln_hypervisor::{
    ClockReading, HypervisorError, InterruptControllerState, InterruptMessage, RegisterId,
    VcpuClock, VcpuState, VcpuStop, counter_frequency,
};

use crate::guest::{
    ADDRESSES, Access, DEVICE, Guest, RAM, Recorder, VECTORS, guest_code, power_off, write,
};
use crate::interrupts::{enable_interrupts, report_interrupt, wait_for_interrupts};

guest_code! {
    /// Changes registers of the debugger, of the threads and of the interrupt controller.
    fn change_registers() {
        "mov x1, #0x1100"
        "msr dbgbvr0_el1, x1"
        "msr dbgwvr3_el1, x1"
        "mov x1, #0x8000"
        "msr mdscr_el1, x1"
        "mov x1, #0x33"
        "msr s3_0_c13_c0_7, x1"
        "msr s3_3_c13_c0_7, x1"
        "msr s3_3_c13_c0_5, x1"
        "msr tpidr_el1, x1"
        "msr cntp_cval_el0, x1"
        "mov x1, #0xa0"
        "msr s3_0_c4_c6_0, x1"
        "mov x1, #1"
        "msr s3_0_c12_c12_7, x1"
        "isb"
    }

    /// Reports the same registers.
    fn report_changed_registers() {
        "mov x9, #0x20000000"
        "mrs x1, dbgbvr0_el1"
        "str x1, [x9]"
        "mrs x1, dbgwvr3_el1"
        "str x1, [x9]"
        "mrs x1, mdscr_el1"
        "str x1, [x9]"
        "mrs x1, s3_0_c13_c0_7"
        "str x1, [x9]"
        "mrs x1, s3_3_c13_c0_7"
        "str x1, [x9]"
        "mrs x1, s3_3_c13_c0_5"
        "str x1, [x9]"
        "mrs x1, tpidr_el1"
        "str x1, [x9]"
        "mrs x1, cntp_cval_el0"
        "str x1, [x9]"
        "mrs x1, s3_0_c4_c6_0"
        "str x1, [x9]"
        "mrs x1, s3_0_c12_c12_7"
        "str x1, [x9]"
    }

    /// Starts the timer, which expires after 4 million ticks.
    fn start_slow_timer() {
        "mrs x1, cntvct_el0"
        "mov x2, #0x400000"
        "add x1, x1, x2"
        "msr cntv_cval_el0, x1"
        "mov x1, #1"
        "msr cntv_ctl_el0, x1"
        "isb"
    }
}

/// The state of a guest, except its memory. The code of the guests in this module never changes.
struct Saved {
    vcpu: VcpuState,
    clock: VcpuClock,
    at: ClockReading,
    interrupts: InterruptControllerState,
}

impl Saved {
    /// Saves a guest whose vCPU belongs to this thread.
    fn of(mut guest: Guest) -> Self {
        let at = guest.vm.clock().unwrap();
        let controller = guest.vm.savable_interrupt_controller().unwrap();
        let interrupts = controller.save_interrupt_controller().unwrap();
        let vcpu = guest.vcpu();
        Self {
            clock: vcpu.clock(&at).unwrap(),
            vcpu: vcpu.state().unwrap(),
            at,
            interrupts,
        }
    }

    /// Continues the guest in a new VM with the same code. The counter has stopped meanwhile.
    fn restore(&self, code: &[&[u8]]) -> Guest {
        let mut guest = guest(code);
        let now = guest.vm.clock().unwrap();
        assert!(now.host_counter > self.at.host_counter);
        let vcpu = guest.vcpu();
        vcpu.attach_to_thread().unwrap();
        vcpu.set_state(&self.vcpu).unwrap();
        vcpu.set_clock(&self.clock, &now).unwrap();
        restore_interrupts(&guest, &self.interrupts).unwrap();
        guest
    }
}

/// Returns a guest that reports each interrupt.
fn guest(code: &[&[u8]]) -> Guest {
    let guest = Guest::new(code);
    guest.load(VECTORS + 0x280, &[report_interrupt()]);
    guest
}

/// Sets the state of the interrupt controller.
fn restore_interrupts(
    guest: &Guest,
    state: &InterruptControllerState,
) -> Result<(), HypervisorError> {
    let controller = guest.vm.savable_interrupt_controller().unwrap();
    controller.restore_interrupt_controller(state)
}

/// Runs a guest in this thread for some time, and returns its accesses.
fn run_for(guest: &mut Guest, time: Duration) -> Vec<Access> {
    let vcpu = guest.vcpu();
    let interrupter = vcpu.attach_to_thread().unwrap();
    let devices = Recorder::default();
    thread::scope(|scope| {
        scope.spawn(move || {
            thread::sleep(time);
            interrupter.interrupt().unwrap();
        });
        assert_eq!(vcpu.run(&devices).unwrap(), VcpuStop::Interrupted);
    });
    devices.into_accesses()
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn registers_of_all_kinds_survive_a_restore() {
    const REPORT: u64 = RAM + 0x1000;
    let mut original = guest(&[change_registers(), wait_for_interrupts()]);
    original.load(REPORT, &[report_changed_registers(), power_off()]);
    assert_eq!(
        run_for(&mut original, Duration::from_millis(20)),
        [write(DEVICE, 0)]
    );
    let vcpu = original.vcpu();
    vcpu.set_register(RegisterId::PROGRAM_COUNTER, REPORT)
        .unwrap();
    let saved = Saved::of(original);

    let mut restored = saved.restore(&[change_registers()]);
    restored.load(REPORT, &[report_changed_registers(), power_off()]);
    let expected = [
        0x1100, 0x1100, 0x8000, 0x33, 0x33, 0x33, 0x33, 0x33, 0xa0, 1,
    ];
    assert_eq!(
        restored.run(),
        expected.map(|value: u64| write(DEVICE, value))
    );
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn pending_interrupts_survive_a_restore() {
    let code = [enable_interrupts(), wait_for_interrupts()];
    let mut original = guest(&code);
    let moment = Duration::from_millis(20);
    assert_eq!(run_for(&mut original, moment), [write(DEVICE, 0)]);
    original.vm.raise_pin(3);
    original.vm.raise_interrupt(InterruptMessage {
        address: ADDRESSES.message_controller.as_u64() + 0x40,
        data: 70,
        device_id: 0,
    });
    let saved = Saved::of(original);

    // Each restore has the same interrupts.
    for _ in 0..2 {
        let mut restored = saved.restore(&code);
        let pending = [35, 70].map(|interrupt| write(DEVICE, interrupt));
        assert_eq!(run_for(&mut restored, moment), pending);
        restored.vm.raise_pin(4);
        assert_eq!(run_for(&mut restored, moment), [write(DEVICE, 36)]);
    }
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn the_timer_continues_after_a_restore() {
    let code = [
        enable_interrupts(),
        start_slow_timer(),
        wait_for_interrupts(),
    ];
    let mut original = guest(&code);
    let period = Duration::from_secs(0x40_0000) / u32::try_from(counter_frequency()).unwrap();
    assert_eq!(run_for(&mut original, period / 4), [write(DEVICE, 0)]);
    let saved = Saved::of(original);
    // The counter of the guest stops, so its timer does not expire during this time.
    thread::sleep(period);

    let mut restored = saved.restore(&code);
    assert_eq!(run_for(&mut restored, period / 4), []);
    assert_eq!(run_for(&mut restored, period), [write(DEVICE, 27)]);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn an_invalid_interrupt_controller_is_refused() {
    let code = [enable_interrupts(), wait_for_interrupts()];
    let mut original = guest(&code);
    let moment = Duration::from_millis(20);
    run_for(&mut original, moment);
    let saved = Saved::of(original);
    let state = saved.interrupts.opaque.as_ref().unwrap().as_bytes();

    let mut restored = saved.restore(&code);
    let mut random = state.to_vec();
    let mut value = 1_u32;
    for byte in &mut random {
        value = value.wrapping_mul(1_103_515_245).wrapping_add(12345);
        *byte = value.to_le_bytes()[2];
    }
    let mut padded = state.to_vec();
    padded.resize(2 << 20, 0);
    let half = &state[..state.len() / 2];
    for invalid in [&[][..], &state[..1], half, &random, &padded] {
        let invalid = InterruptControllerState {
            opaque: Some(invalid.into()),
            ..InterruptControllerState::default()
        };
        restore_interrupts(&restored, &invalid).unwrap_err();
    }
    let of_kvm = InterruptControllerState::default();
    restore_interrupts(&restored, &of_kvm).unwrap_err();

    // The VM still has its previous state.
    restored.vm.raise_pin(3);
    assert_eq!(run_for(&mut restored, moment), [write(DEVICE, 35)]);
}
