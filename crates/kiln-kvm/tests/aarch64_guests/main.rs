//! Tests with minimal aarch64 guests on KVM. Each guest consists of a few instructions that run
//! without page tables.
//!
//! A guest reports its results with writes to a device, and ends with a PSCI call.
#![cfg(all(target_os = "linux", target_arch = "aarch64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod attached_files;
mod debugging;
mod guest;
mod interrupts;
mod scalable_vectors;

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use guest::{Access, DEVICE, Guest, POWER_OFF, RAM, REPORT_COUNTER, Recorder, write};
use kiln_hypervisor::{
    DeviceAccess, Doorbell, DoorbellAddress, DoorbellValue, HostFeatures, RegisterId, Vcpu,
    VcpuInterrupter, VcpuStart, VcpuState, VcpuStop,
};
use kiln_kvm::Kvm;
use kiln_units::GuestAddress;
use serde_json::{Value, json};
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

/// The address of the code of the second vCPU.
const SECOND_CODE: u64 = RAM + 0x1000;

/// The ID of `CNTV_CTL_EL0`, the control register of the virtual timer, in a saved state.
const TIMER_CONTROL: &str = "0x603000000013df19";

/// Resets the guest with the PSCI call `SYSTEM_RESET`.
const RESET: &[u32] = &[
    0xd2b0_8000, // mov x0, 0x84000000
    0xf280_0120, // movk x0, 0x9
    0xd400_0002, // hvc 0
];

/// Writes X0 and the affinity of the vCPU to the device.
const REPORT_AFFINITY: &[u32] = &[
    0xd2a2_0009, // mov x9, DEVICE
    0xf900_0120, // str x0, [x9]
    0xd538_00a0, // mrs x0, mpidr_el1
    0xf900_0120, // str x0, [x9]
];

/// Reads a byte from the device, and writes it back as 64 bits.
const ECHO: &[u32] = &[
    0xd2a2_0009, // mov x9, DEVICE
    0x3940_0120, // ldrb w0, [x9]
    0xf900_0120, // str x0, [x9]
];

#[test]
#[ignore = "needs a lab host"]
fn a_guest_accesses_devices_and_ends() {
    let access = &[
        0xd2a2_0009, // mov x9, DEVICE
        0x5282_4680, // mov w0, 0x1234
        0x7900_0120, // strh w0, [x9]
        0x3940_1121, // ldrb w1, [x9, 4]
        0xf900_0521, // str x1, [x9, 8]
    ];
    let mut guest = Guest::new(&[access, POWER_OFF]);
    let expected = [
        Access::Write(DEVICE, vec![0x34, 0x12]),
        Access::Read(DEVICE + 4, 1),
        write(DEVICE + 8, 0x5a),
    ];
    assert_eq!(guest.run(), expected);

    let mut guest = Guest::new(&[RESET]);
    let stop = guest.vcpu.run(&Recorder::default()).unwrap();
    assert_eq!(stop, VcpuStop::Reset);
}

#[test]
#[ignore = "needs a lab host"]
fn the_host_has_guest_addresses_of_at_most_40_bits() {
    let bits = Kvm::open().unwrap().guest_address_bits();
    assert!((32..=40).contains(&bits), "{bits}");
}

/// A thread that returns the vCPU, its last stop and its accesses.
type RunningVcpu = JoinHandle<(Box<dyn Vcpu>, VcpuStop, Vec<Access>)>;

/// Runs a vCPU on a thread of its own.
fn run_on_thread(mut vcpu: Box<dyn Vcpu>) -> (RunningVcpu, Box<dyn VcpuInterrupter>) {
    let (sender, interrupter) = channel();
    let thread = thread::spawn(move || {
        sender.send(vcpu.attach_to_thread().unwrap()).unwrap();
        let devices = Recorder::default();
        let stop = vcpu.run(&devices).unwrap();
        (vcpu, stop, devices.into_accesses())
    });
    (thread, interrupter.recv().unwrap())
}

#[test]
#[ignore = "needs a lab host"]
fn a_vcpu_starts_another_vcpu() {
    let start_second = &[
        0xd2b8_8000, // mov x0, 0xc4000000
        0xf280_0060, // movk x0, 0x3 (CPU_ON)
        0xd280_0021, // mov x1, 1 (the affinity)
        0xd2a8_0002, // mov x2, RAM
        0xf282_0002, // movk x2, 0x1000
        0xd280_00e3, // mov x3, 7 (the argument)
        0xd400_0002, // hvc 0
        0xd503_207f, // wfi
        0x17ff_ffff, // b to wfi
    ];
    let guest = Guest::without_interrupt_controller(&[start_second]);
    guest.load(SECOND_CODE, &[REPORT_AFFINITY, POWER_OFF]);
    let second = guest.vm.create_vcpu(1).unwrap();
    second.initialise(VcpuStart::PoweredOff).unwrap();
    let affinity = second.register(RegisterId::AFFINITY).unwrap();
    assert_eq!(affinity & 0xff, 1);
    guest.start_interrupt_controller();

    let (second, _) = run_on_thread(second);
    let (first, interrupter) = run_on_thread(guest.vcpu);
    let (_, stop, accesses) = second.join().unwrap();
    assert_eq!(stop, VcpuStop::PowerOff);
    assert_eq!(accesses, [write(DEVICE, 7), write(DEVICE, affinity)]);
    interrupter.interrupt().unwrap();
    let (_, stop, accesses) = first.join().unwrap();
    assert_eq!((stop, accesses), (VcpuStop::Interrupted, vec![]));
}

#[test]
#[ignore = "needs a lab host"]
fn the_written_pages_are_recorded() {
    let write_pages = &[
        0xd2a8_0009, // mov x9, RAM
        0xf286_0009, // movk x9, 0x3000
        0xf900_0129, // str x9, [x9]
        0xf910_0129, // str x9, [x9, 0x2000]
    ];
    let mut guest = Guest::new(&[write_pages, POWER_OFF]);
    guest
        .vm
        .written_page_recorder()
        .unwrap()
        .track_written_pages()
        .unwrap();
    assert_eq!(guest.run(), []);
    let written = || {
        guest
            .vm
            .written_page_recorder()
            .unwrap()
            .take_written_pages()
            .unwrap()[0]
            .pages[0]
    };
    assert_eq!(written(), 1 << 3 | 1 << 5);
    assert_eq!(written(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_doorbell_signals_only_its_event() {
    let ring = &[
        0xd2a2_0009, // mov x9, DEVICE
        0x5280_0020, // mov w0, 1
        0x7900_0120, // strh w0, [x9]
        0x5280_0040, // mov w0, 2
        0x7900_0120, // strh w0, [x9]
        0x3900_1120, // strb w0, [x9, 4]
        0xb900_0520, // str w0, [x9, 4]
    ];
    let mut guest = Guest::new(&[ring, POWER_OFF]);
    let events = [(); 2].map(|()| EventFd::new(EFD_NONBLOCK).unwrap());
    let doorbells = [
        (DEVICE, DoorbellValue::U16(1)),
        (DEVICE + 4, DoorbellValue::Any),
    ];
    let controller = guest.vm.clone().doorbells().unwrap();
    for ((address, value), event) in doorbells.into_iter().zip(&events) {
        let address = DoorbellAddress::Memory(GuestAddress::new(address));
        let doorbell = Doorbell { address, value };
        controller.add_doorbell(doorbell, event).unwrap();
    }
    assert_eq!(guest.run(), [Access::Write(DEVICE, vec![2, 0])]);
    assert_eq!(events.map(|event| event.read().unwrap()), [1, 2]);
}

#[test]
#[ignore = "needs a lab host"]
fn the_initial_state_resets_a_vcpu() {
    let mut guest = Guest::new(&[ECHO, POWER_OFF]);
    let first = guest.vcpu.state().unwrap();
    let accesses = guest.run();
    assert_eq!(accesses, [Access::Read(DEVICE, 1), write(DEVICE, 0x5a)]);
    assert_ne!(guest.vcpu.state().unwrap(), first);
    guest.vcpu.set_state(&first).unwrap();
    assert_eq!(guest.vcpu.state().unwrap(), first);
    assert_eq!(guest.run(), accesses);
}

/// A device whose vCPU is interrupted during a read of the guest.
struct PauseButton {
    /// Reports the read of the guest.
    reached: Sender<()>,
    /// Reports the interruption of the vCPU.
    interrupted: Mutex<Receiver<()>>,
}

impl DeviceAccess for PauseButton {
    fn read_port(&self, _port: u16, _data: &mut [u8]) {}

    fn write_port(&self, _port: u16, _data: &[u8]) {}

    fn read_memory(&self, _address: GuestAddress, data: &mut [u8]) {
        self.reached.send(()).unwrap();
        self.interrupted.lock().unwrap().recv().unwrap();
        data.fill(0x5b);
    }

    fn write_memory(&self, _address: GuestAddress, _data: &[u8]) {}

    fn end_interrupt(&self, _vector: u8) {}
}

/// Runs a guest until it reads from a device, interrupts its vCPU, and returns the vCPU.
fn run_to_pause(mut vcpu: Box<dyn Vcpu>) -> Box<dyn Vcpu> {
    let (reached, arrival) = channel();
    let (press, pressed) = channel();
    let (attached, interrupters) = channel();
    let devices = PauseButton {
        reached,
        interrupted: Mutex::new(pressed),
    };
    let thread = thread::spawn(move || {
        attached.send(vcpu.attach_to_thread().unwrap()).unwrap();
        assert_eq!(vcpu.run(&devices).unwrap(), VcpuStop::Interrupted);
        vcpu
    });
    arrival.recv().unwrap();
    let interrupter = interrupters.recv().unwrap();
    interrupter.interrupt().unwrap();
    // The signal must arrive before the guest continues, because the guest then ends.
    thread::sleep(Duration::from_millis(10));
    press.send(()).unwrap();
    thread.join().unwrap()
}

/// Returns the saved state without the status bit of the virtual timer in `CNTV_CTL_EL0`. This bit
/// is read-only, and undefined for a disabled timer. Linux 6.18 returns the bit of the processor.
fn without_timer_status(state: &VcpuState) -> Value {
    /// `ISTATUS`, in the first byte of the register.
    const STATUS: u8 = 1 << 2;
    let mut state = serde_json::to_value(state).unwrap();
    let registers = state["registers"].as_array_mut().unwrap();
    let control = registers
        .iter_mut()
        .find(|register| register["id"] == TIMER_CONTROL)
        .unwrap();
    let value = control["value"].as_str().unwrap();
    let first = u8::from_str_radix(&value[..2], 16).unwrap() & !STATUS;
    control["value"] = format!("{first:02x}{}", &value[2..]).into();
    state
}

#[test]
#[ignore = "needs a lab host"]
fn a_vcpu_continues_in_another_vm() {
    /// The most ticks between the clocks of the two guests: 1 s at 1 GHz, which is the highest
    /// frequency of a counter.
    const MAX_DIFFERENCE: u64 = 1_000_000_000;
    let code = &[ECHO, REPORT_COUNTER, POWER_OFF];
    let mut source = Guest::new(code);
    source.vcpu = run_to_pause(source.vcpu);
    let started = Instant::now();
    let state = source.vcpu.state().unwrap();
    let read = started.elapsed();
    let now = source.vm.clock().unwrap();
    let clock = source.vcpu.clock(&now).unwrap();

    let mut copy = Guest::new(code);
    let saved = serde_json::to_string(&state).unwrap();
    let parsed: VcpuState = serde_json::from_str(&saved).unwrap();
    let started = Instant::now();
    copy.vcpu.set_state(&parsed).unwrap();
    let written = started.elapsed();
    println!(
        "{} bytes, read in {read:?}, written in {written:?}",
        saved.len()
    );
    copy.vcpu.set_clock(&clock, &now).unwrap();
    let copied = copy.vcpu.state().unwrap();
    assert_eq!(without_timer_status(&copied), without_timer_status(&state));

    // The copy does not repeat the read, and its registers have the saved values. Its counter
    // continues from the saved value.
    for guest in [&mut copy, &mut source] {
        let accesses = guest.run();
        let [echo, Access::Write(DEVICE, counter)] = accesses.as_slice() else {
            unreachable!("{accesses:x?}");
        };
        assert_eq!(*echo, write(DEVICE, 0x5b));
        let counter = u64::from_le_bytes(counter.as_slice().try_into().unwrap());
        let elapsed = counter.checked_sub(clock.virtual_counter).unwrap();
        println!("{elapsed} ticks after the pause");
        assert!(elapsed < MAX_DIFFERENCE, "{elapsed}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_saved_counter_continues_from_its_value() {
    let guest = Guest::new(&[POWER_OFF]);
    let now = guest.vm.clock().unwrap();
    let mut clock = guest.vcpu.clock(&now).unwrap();
    let has_physical_counter = clock.physical_counter.is_some();
    clock.virtual_counter = 1 << 40;
    clock.physical_counter = has_physical_counter.then_some(1 << 41);
    guest.vcpu.set_clock(&clock, &now).unwrap();
    let after = guest.vcpu.clock(&now).unwrap();
    println!("{clock:?} was set, {after:?} is the result");
    // Each access reads the counter of the host at a slightly different time.
    let is_close = |value: u64, expected: u64| value.abs_diff(expected) < 1_000_000;
    assert!(is_close(after.virtual_counter, 1 << 40));
    let physical = after.physical_counter.unwrap_or(1 << 41);
    assert!(is_close(physical, 1 << 41));
}

#[test]
#[ignore = "needs a lab host"]
fn invalid_states_are_rejected() {
    let guest = Guest::new(&[POWER_OFF]);
    let state = serde_json::to_value(guest.vcpu.state().unwrap()).unwrap();
    for (id, value) in [
        ("0x6030000000100000", "00"),
        ("0x6030000000100000", ""),
        ("0x6030000000100000", "000000000000000000"),
        ("0x0", "00"),
        ("0xffffffffffffffff", "0000000000000000"),
    ] {
        let mut invalid = state.clone();
        invalid["registers"][0] = json!({ "id": id, "value": value });
        let invalid: VcpuState = serde_json::from_value(invalid).unwrap();
        println!("{}", guest.vcpu.set_state(&invalid).unwrap_err());
    }
}
