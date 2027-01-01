//! Guests that continue in a new VM.

use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use kiln_hypervisor::{
    ClockReading, HypervisorError, InterruptControllerState, InterruptMessage, RegisterId,
    VcpuClock, VcpuStart, VcpuState, VcpuStop, counter_frequency,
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

    /// Starts a timer while interrupts are masked, and accepts them after the first gate.
    fn run_periodic_timer() {
        "msr daifset, #2"
        "mov x27, #0x9000"
        "movk x27, #1, lsl #32"
        "mrs x1, cntvct_el0"
        "add x1, x1, #0x40, lsl #12"
        "msr cntv_cval_el0, x1"
        "mov x1, #1"
        "msr cntv_ctl_el0, x1"
        "isb"
        "1:"
        "ldr x1, [x27]"
        "cbz x1, 1b"
        "msr daifclr, #2"
        "2:"
        "wfi"
        "b 2b"
    }

    /// The handler of the periodic timer, with a gate after each step: accept the interrupt, set
    /// the timer again, and end the interrupt.
    fn handle_periodic_timer() {
        "mov x28, #0x20000000"
        "mrs x29, s3_0_c12_c12_0"
        "1:"
        "ldr x1, [x27, #8]"
        "cbz x1, 1b"
        "mrs x1, cntvct_el0"
        "add x1, x1, #0x40, lsl #12"
        "msr cntv_cval_el0, x1"
        "isb"
        "2:"
        "ldr x1, [x27, #16]"
        "cbz x1, 2b"
        "msr s3_0_c12_c12_1, x29"
        "3:"
        "ldr x1, [x27, #24]"
        "cbz x1, 3b"
        "str x29, [x28]"
        "eret"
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
        self.write_to(&mut guest);
        guest
    }

    /// Gives this state to a new guest.
    fn write_to(&self, guest: &mut Guest) {
        let now = guest.vm.clock().unwrap();
        assert!(now.host_counter > self.at.host_counter);
        let vcpu = guest.vcpu();
        vcpu.attach_to_thread().unwrap();
        vcpu.set_state(&self.vcpu).unwrap();
        vcpu.set_clock(&self.clock, &now).unwrap();
        restore_interrupts(guest, &self.interrupts).unwrap();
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
    run_while(guest, |_| thread::sleep(time))
}

/// Runs a guest in this thread until it has made this many accesses, and returns them.
fn run_until(guest: &mut Guest, count: usize) -> Vec<Access> {
    run_while(guest, |devices| {
        devices.wait_for(count);
        // An unexpected further access follows soon.
        thread::sleep(Duration::from_millis(20));
    })
}

/// Runs a guest in this thread until another thread has executed `wait`, and returns its accesses.
fn run_while(guest: &mut Guest, wait: impl FnOnce(&Recorder) + Send) -> Vec<Access> {
    let vcpu = guest.vcpu();
    let interrupter = vcpu.attach_to_thread().unwrap();
    let devices = Recorder::default();
    thread::scope(|scope| {
        scope.spawn(|| {
            wait(&devices);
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
    assert_eq!(run_until(&mut original, 1), [write(DEVICE, 0)]);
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
    assert_eq!(run_until(&mut original, 1), [write(DEVICE, 0)]);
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
        assert_eq!(run_until(&mut restored, 2), pending);
        restored.vm.raise_pin(4);
        assert_eq!(run_until(&mut restored, 1), [write(DEVICE, 36)]);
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
    let started = Instant::now();
    let mut accesses = run_until(&mut original, 1);
    let first_run = started.elapsed();
    let saved = Saved::of(original);
    // The counter of the guest stops, so its timer does not expire during this time.
    thread::sleep(period);

    let mut restored = saved.restore(&code);
    let started = Instant::now();
    accesses.extend(run_for(&mut restored, period / 4));
    // On a busy host, the guest can run for longer than requested.
    let is_early = first_run + started.elapsed() < period;
    assert!(!is_early || accesses.len() == 1, "{accesses:?}");
    let missing = 2_usize.saturating_sub(accesses.len());
    accesses.extend(run_until(&mut restored, missing));
    assert_eq!(accesses, [0, 27].map(|value| write(DEVICE, value)));
}

/// The interrupt of the timer can be pending or active in the saved state, with the timer expired
/// or not.
#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_periodic_timer_continues_from_every_step() {
    const GATES: u64 = RAM + 0x9000;
    let code = [enable_interrupts(), run_periodic_timer()];
    let start = |open: usize| {
        let gates: Vec<u8> = (0..4)
            .flat_map(|gate| u64::from(gate < open).to_le_bytes())
            .collect();
        let guest = guest(&code);
        guest.load(VECTORS + 0x280, &[handle_periodic_timer()]);
        guest.load(GATES, &[&gates]);
        guest
    };
    let mut failed = Vec::new();
    for closed in 0..4 {
        let mut original = start(closed);
        run_for(&mut original, Duration::from_millis(60));
        let saved = Saved::of(original);
        let mut restored = start(4);
        saved.write_to(&mut restored);
        let accesses = run_until(&mut restored, 5);
        if accesses.len() < 5 || accesses.iter().any(|access| *access != write(DEVICE, 27)) {
            failed.push(closed);
        }
    }
    assert_eq!(failed, []);
}

/// The threads of the vCPUs can start in any order. The guest expects the registers for its private
/// interrupts at the place of the first vCPU.
#[test]
#[ignore = "needs Hypervisor.framework"]
fn each_vcpu_keeps_its_interrupts() {
    let code = [
        enable_interrupts(),
        start_slow_timer(),
        wait_for_interrupts(),
    ];
    // Runs a guest whose second vCPU has a thread before the first one.
    let run = |saved: Option<&Saved>| {
        let mut guest = Guest::without_interrupt_controller(&code);
        guest.load(VECTORS + 0x280, &[report_interrupt()]);
        let mut second = guest.vm.create_vcpu(1).unwrap();
        second.initialise(VcpuStart::PoweredOff).unwrap();
        guest.start_interrupt_controller();
        let (end, ended) = channel::<()>();
        let thread = thread::spawn(move || {
            second.attach_to_thread().unwrap();
            let _ = ended.recv();
        });
        // The attachment of the second vCPU waits for that of the first one.
        thread::sleep(Duration::from_millis(20));
        guest.vcpu().attach_to_thread().unwrap();
        if let Some(saved) = saved {
            saved.write_to(&mut guest);
        }
        let accesses = run_until(&mut guest, 1);
        drop(end);
        thread.join().unwrap();
        (guest, accesses)
    };
    let (original, accesses) = run(None);
    assert_eq!(accesses, [write(DEVICE, 0)]);
    let saved = Saved::of(original);
    let (_, accesses) = run(Some(&saved));
    assert_eq!(accesses, [write(DEVICE, 27)]);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn an_invalid_interrupt_controller_is_refused() {
    let code = [enable_interrupts(), wait_for_interrupts()];
    let mut original = guest(&code);
    run_until(&mut original, 1);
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
    assert_eq!(run_until(&mut restored, 1), [write(DEVICE, 35)]);
}
