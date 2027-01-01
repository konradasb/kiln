//! Tests of the state of a vCPU: its content after a pause, its restore, and invalid states.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use kiln_hypervisor::{DeviceAccess, ModelRegister, Vcpu, VcpuState, VcpuStop};
use kiln_units::GuestAddress;
use serde_json::json;

use crate::guest::{Access, CODE, END, Guest};

/// Changes a debug register, a model-specific register and the floating-point registers, and then
/// writes to a port: `mov eax, 0x12345678`, `mov dr0, eax`, `mov ecx, 0xc0000102`, `wrmsr`, `fld1`,
/// `out 0x42, al`.
const CHANGE_REGISTERS: &[u8] = &[
    0x66, 0xb8, 0x78, 0x56, 0x34, 0x12, 0x0f, 0x23, 0xc0, 0x66, 0xb9, 0x02, 0x01, 0x00, 0xc0, 0x0f,
    0x30, 0xd9, 0xe8, 0xe6, 0x42,
];

#[test]
#[ignore = "needs a lab host"]
fn the_initial_state_resets_a_vcpu() {
    let mut guest = Guest::new(&[CHANGE_REGISTERS, END]);
    let first = guest.vcpu.state().unwrap();
    let as_new = format!("{first:?}");
    // The output of `assert_eq!` would be too long for complete states.
    let has_changed = |guest: &Guest| {
        let now = format!("{:?}", guest.vcpu.state().unwrap());
        let parts = now.split(", ").zip(as_new.split(", "));
        let changed: Vec<_> = parts.filter(|(now, new)| now != new).collect();
        println!("{changed:?}");
        !changed.is_empty()
    };
    let accesses = guest.run();
    assert_eq!(accesses.len(), 1);
    for _ in 0..3 {
        assert!(has_changed(&guest));
        guest.vcpu.set_state(&first).unwrap();
        assert!(!has_changed(&guest));
        assert_eq!(guest.run(), accesses);
    }
    let started = Instant::now();
    let state = guest.vcpu.state().unwrap();
    let read = started.elapsed();
    let started = Instant::now();
    guest.vcpu.set_state(&state).unwrap();
    let written = started.elapsed();
    println!("a state is read in {read:?}, and written in {written:?}");
}

/// A device whose vCPU is interrupted during an access of the guest.
struct PauseButton {
    /// Reports the access of the guest.
    reached: Sender<()>,
    /// Reports the interruption of the vCPU.
    interrupted: Mutex<Receiver<()>>,
}

impl PauseButton {
    /// Waits until the vCPU was interrupted.
    fn press(&self) {
        self.reached.send(()).unwrap();
        self.interrupted.lock().unwrap().recv().unwrap();
    }
}

impl DeviceAccess for PauseButton {
    fn read_port(&self, port: u16, data: &mut [u8]) {
        if port == 0x44 {
            self.press();
            data.fill(0x5a);
        }
    }

    fn write_port(&self, port: u16, _data: &[u8]) {
        if port == 0x44 {
            self.press();
        }
    }

    fn read_memory(&self, _address: GuestAddress, data: &mut [u8]) {
        self.press();
        data.fill(0x5a);
    }

    fn write_memory(&self, _address: GuestAddress, _data: &[u8]) {}

    fn end_interrupt(&self, _vector: u8) {}
}

/// Runs a guest until it accesses port 0x44 or a device address, interrupts its vCPU, and returns
/// the vCPU.
fn run_to_pause(mut vcpu: Box<dyn Vcpu>) -> Box<dyn Vcpu> {
    let (reached, arrival) = channel();
    let (press, interrupted) = channel();
    let (attached, from_thread) = channel();
    let devices = PauseButton {
        reached,
        interrupted: Mutex::new(interrupted),
    };
    let thread = thread::spawn(move || {
        attached.send(vcpu.attach_to_thread().unwrap()).unwrap();
        assert_eq!(vcpu.run(&devices).unwrap(), VcpuStop::Interrupted);
        vcpu
    });
    arrival.recv().unwrap();
    let of_vcpu = from_thread.recv().unwrap();
    of_vcpu.interrupt().unwrap();
    // The signal must arrive before the guest continues, because the guest then ends.
    thread::sleep(Duration::from_millis(10));
    press.send(()).unwrap();
    thread.join().unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn the_state_of_a_paused_vcpu_includes_its_last_access() {
    // `in al, 0x44` and `mov al, [0x8000]`.
    for access in [&[0xe4, 0x44][..], &[0xa0, 0x00, 0x80]] {
        let mut guest = Guest::new(&[access, END]);
        guest.vcpu = run_to_pause(guest.vcpu);
        let registers = guest.vcpu.general_registers().unwrap();
        assert_eq!(registers.rax & 0xff, 0x5a, "{access:x?}");
        let next = CODE.as_u64() + u64::try_from(access.len()).unwrap();
        assert_eq!(registers.rip, next, "{access:x?}");
    }
}

/// Returns the TSC of a vCPU.
fn time_stamp_counter(vcpu: &dyn Vcpu) -> u64 {
    vcpu.model_registers(&[0x10]).unwrap()[0].value
}

#[test]
#[ignore = "needs a lab host"]
fn a_vcpu_continues_in_another_vm() {
    // `mov ax, 0x1234`, `out 0x44, al`, `xchg al, ah`, `out 0x43, al`.
    let swap = [0xb8, 0x34, 0x12, 0xe6, 0x44, 0x86, 0xc4, 0xe6, 0x43];
    let code: &[&[u8]] = &[CHANGE_REGISTERS, &swap, END];
    let mut source = Guest::new(code);
    source.vcpu = run_to_pause(source.vcpu);
    let state = source.vcpu.state().unwrap();
    let clock = source.vm.clock().unwrap();
    let vcpu_clock = source.vcpu.clock(&clock).unwrap();

    let mut copy = Guest::new(code);
    let saved = serde_json::to_string(&state).unwrap();
    copy.vcpu
        .set_state(&serde_json::from_str(&saved).unwrap())
        .unwrap();
    copy.vm.set_clock(clock.guest, Some(clock.wall)).unwrap();
    let now = copy.vm.clock().unwrap();
    copy.vcpu.set_clock(&vcpu_clock, &now).unwrap();
    assert_eq!(copy.vcpu.clock(&now).unwrap(), vcpu_clock);
    let restored = copy.vcpu.state().unwrap();
    assert_eq!(restored, state);
    // The TSC of the copy is behind by the time of the restore, because the test did not add this
    // time. The clock of the VM includes it.
    let time = time_stamp_counter(&*copy.vcpu);
    let behind = time_stamp_counter(&*source.vcpu).checked_sub(time).unwrap();
    println!("{} bytes, {behind} cycles behind", saved.len());
    assert!(behind < 1_000_000_000, "{behind}");
    // The host can preempt the test between two readings, but not each time.
    let distances = (0..10).map(|_| {
        let now = copy.vm.clock().unwrap().guest;
        now.abs_diff(source.vm.clock().unwrap().guest)
    });
    let apart = distances.min().unwrap();
    println!("the clocks of the VMs are {apart:?} apart");
    assert!(apart < Duration::from_millis(5), "{apart:?}");

    // The copy does not repeat the write to port 0x44, and its registers have the saved values.
    assert_eq!(copy.run(), [Access::PortWrite(0x43, vec![0x12])]);
    assert_eq!(source.run(), [Access::PortWrite(0x43, vec![0x12])]);
}

/// KVM does not list these registers among those of a vCPU.
#[test]
#[ignore = "needs a lab host"]
fn the_state_contains_the_memory_types() {
    // The base and the mask of a range of 1 MiB, two fixed ranges, and the default type.
    let registers = [
        (0x200, 0xc000_0000),
        (0x201, 0xf_fff0_0800),
        (0x250, 0x0606_0606_0606_0606),
        (0x26f, 0x0505_0505_0505_0505),
        (0x2ff, 0xc06),
    ];
    let registers = registers.map(|(index, value)| ModelRegister { index, value });
    let indexes = registers.map(|register| register.index);
    let source = Guest::new(&[END]);
    let first = source.vcpu.state().unwrap();
    let as_new = source.vcpu.model_registers(&indexes).unwrap();
    source.vcpu.set_model_registers(&registers).unwrap();
    let copy = Guest::new(&[END]);
    copy.vcpu.set_state(&source.vcpu.state().unwrap()).unwrap();
    assert_eq!(copy.vcpu.model_registers(&indexes).unwrap(), registers);
    // A reboot restores the first state.
    source.vcpu.set_state(&first).unwrap();
    assert_eq!(source.vcpu.model_registers(&indexes).unwrap(), as_new);
}

#[test]
#[ignore = "needs a lab host"]
fn invalid_states_are_rejected() {
    let guest = Guest::new(&[END]);
    let state = serde_json::to_value(guest.vcpu.state().unwrap()).unwrap();
    for (field, value) in [
        ("extended", json!("00")),
        ("local_apic", json!("")),
        ("nested_guest", json!("0000")),
        ("extended_control", json!(0)),
        ("model", json!([{ "index": 0x1234_5678, "value": 1 }])),
    ] {
        let mut invalid = state.clone();
        assert!(invalid.get(field).is_some(), "{field}");
        invalid[field] = value;
        let invalid: VcpuState = serde_json::from_value(invalid).unwrap();
        let error = guest.vcpu.set_state(&invalid).unwrap_err();
        println!("{field}: {error}");
    }
    let state: VcpuState = serde_json::from_value(state).unwrap();
    guest.vcpu.set_state(&state).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn an_unknown_register_is_accepted_only_if_its_value_is_zero() {
    let guest = Guest::new(&[END]);
    let state = guest.vcpu.state().unwrap();
    let mut other = serde_json::to_value(&state).unwrap();
    let registers = other["model"].as_array_mut().unwrap();
    registers.insert(0, json!({ "index": 0x1234_5678, "value": 0 }));
    let other = serde_json::from_value(other).unwrap();
    guest.vcpu.set_state(&other).unwrap();
    assert_eq!(guest.vcpu.state().unwrap(), state);
}
