//! Tests with minimal guests on KVM. Each guest consists of a few instructions in real mode.
//!
//! A guest ends with a triple fault: it loads an empty interrupt table, and raises an exception.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kiln_debugger::{Access as Watched, Exception, HardwareBreakpoint, Motion, Trap};
use kiln_hypervisor::{
    Debugging, DeviceAccess, Doorbell, DoorbellAddress, DoorbellValue, GeneralRegisters, Gsi,
    Hypervisor, HypervisorError, InterruptMessage, InterruptRoute, Kvm, Vcpu, VcpuState, VcpuStop,
    Vm,
};
use kiln_memory::{Backing, GuestMemory, PluggableRange, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use serde_json::json;
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

/// The address of the guest code.
const CODE: GuestAddress = GuestAddress::new(0x1000);

/// An address outside RAM that the code can access.
const DEVICE: u16 = 0x8000;

/// `lidt [0x2000]`, `int3`. The memory at this address contains zeros, so the length of the table
/// is 0.
const END: &[u8] = &[0x0f, 0x01, 0x1e, 0x00, 0x20, 0xcc];

/// A device access of a guest.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Access {
    /// A read of this number of bytes from a port.
    PortRead(u16, usize),
    /// A write of these bytes to a port.
    PortWrite(u16, Vec<u8>),
    /// A read of this number of bytes from an address.
    MemoryRead(u64, usize),
    /// A write of these bytes to an address.
    MemoryWrite(u64, Vec<u8>),
}

/// Devices that record each access, and return 0x5a for reads. Port 0x99 has no device.
#[derive(Default)]
struct Recorder(Mutex<Vec<Access>>);

impl Recorder {
    fn push(&self, access: Access) {
        self.0.lock().unwrap().push(access);
    }
}

impl DeviceAccess for Recorder {
    fn read_port(&self, port: u16, data: &mut [u8]) {
        self.push(Access::PortRead(port, data.len()));
        if port != 0x99 {
            data.fill(0x5a);
        }
    }

    fn write_port(&self, port: u16, data: &[u8]) {
        self.push(Access::PortWrite(port, data.to_vec()));
    }

    fn read_memory(&self, address: GuestAddress, data: &mut [u8]) {
        self.push(Access::MemoryRead(address.as_u64(), data.len()));
        data.fill(0x5a);
    }

    fn write_memory(&self, address: GuestAddress, data: &[u8]) {
        self.push(Access::MemoryWrite(address.as_u64(), data.to_vec()));
    }

    fn end_interrupt(&self, _vector: u8) {}
}

/// Two pages of memory for the guest.
const MORE_RAM: PluggableRange = PluggableRange {
    range: RamRange {
        start: GuestAddress::new(0x1_0000),
        size: ByteSize::from_kib(8),
    },
    block_size: ByteSize::from_kib(4),
};

/// A VM with 32 KiB of RAM, and one vCPU at the start of the code.
struct Guest {
    memory: GuestMemory,
    vm: Arc<dyn Vm>,
    vcpu: Box<dyn Vcpu>,
}

impl Guest {
    fn new(code: &[&[u8]]) -> Self {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_kib(32),
        };
        let memory = GuestMemory::with_pluggable(&[ram], Some(MORE_RAM), Backing::Memfd).unwrap();
        memory.write_bytes(CODE, &code.concat()).unwrap();
        let vm: Arc<dyn Vm> = Kvm::open().unwrap().create_vm().unwrap().into();
        vm.add_memory(&memory).unwrap();
        let vcpu = vm.create_vcpu(0).unwrap();
        let mut system = vcpu.system_registers().unwrap();
        system.cs.base = 0;
        system.cs.selector = 0;
        vcpu.set_system_registers(&system).unwrap();
        vcpu.set_general_registers(&GeneralRegisters {
            rip: CODE.as_u64(),
            rsp: 0x7000,
            rflags: 2,
            ..Default::default()
        })
        .unwrap();
        Self { memory, vm, vcpu }
    }

    /// Runs the guest until its end, and returns its accesses.
    fn run(&mut self) -> Vec<Access> {
        let devices = Recorder::default();
        assert_eq!(self.vcpu.run(&devices).unwrap(), VcpuStop::TripleFault);
        devices.0.into_inner().unwrap()
    }
}

#[test]
#[ignore = "needs a lab host"]
fn port_accesses_are_forwarded_one_item_at_a_time() {
    let mut guest = Guest::new(&[
        &[0xba, 0xf8, 0x03], // mov dx, 0x3f8
        &[0xb8, 0x4b, 0x69], // mov ax, 0x694b
        &[0xee],             // out dx, al
        &[0xef],             // out dx, ax
        &[0xbe, 0x00, 0x10], // mov si, 0x1000
        &[0xb9, 0x02, 0x00], // mov cx, 2
        &[0xf3, 0x6f],       // rep outsw
        &[0xe5, 0x70],       // in ax, 0x70
        &[0xa3, 0x00, 0x30], // mov [0x3000], ax
        &[0xe4, 0x99],       // in al, 0x99
        &[0xa2, 0x02, 0x30], // mov [0x3002], al
        END,
    ]);
    let write = |bytes: &[u8]| Access::PortWrite(0x3f8, bytes.to_vec());
    assert_eq!(
        guest.run(),
        [
            write(&[0x4b]),
            write(&[0x4b, 0x69]),
            write(&[0xba, 0xf8]),
            write(&[0x03, 0xb8]),
            Access::PortRead(0x70, 2),
            Access::PortRead(0x99, 1),
        ]
    );
    let answers: [u8; 3] = guest.memory.read(GuestAddress::new(0x3000)).unwrap();
    assert_eq!(answers, [0x5a, 0x5a, 0xff]);
}

#[test]
#[ignore = "needs a lab host"]
fn accesses_outside_ram_are_forwarded_to_devices() {
    let mut guest = Guest::new(&[
        &[0xc7, 0x06, 0x00, 0x80, 0x34, 0x12], // mov word [0x8000], 0x1234
        &[0xa0, 0x04, 0x80],                   // mov al, [0x8004]
        &[0xa2, 0x00, 0x30],                   // mov [0x3000], al
        END,
    ]);
    assert_eq!(
        guest.run(),
        [
            Access::MemoryWrite(DEVICE.into(), vec![0x34, 0x12]),
            Access::MemoryRead(0x8004, 1),
        ]
    );
    let answer: u8 = guest.memory.read(GuestAddress::new(0x3000)).unwrap();
    assert_eq!(answer, 0x5a);
}

#[test]
#[ignore = "needs a lab host"]
fn a_doorbell_signals_only_its_event() {
    let mut guest = Guest::new(&[
        &[0xc7, 0x06, 0x00, 0x80, 0x01, 0x00], // mov word [0x8000], 1
        &[0xc7, 0x06, 0x00, 0x80, 0x02, 0x00], // mov word [0x8000], 2
        &[0xe6, 0x80],                         // out 0x80, al
        END,
    ]);
    let events = [(); 3].map(|()| EventFd::new(EFD_NONBLOCK).unwrap());
    let memory = DoorbellAddress::Memory(GuestAddress::new(DEVICE.into()));
    let doorbells = [
        (memory, DoorbellValue::U16(1)),
        (memory, DoorbellValue::U16(3)),
        (DoorbellAddress::Port(0x80), DoorbellValue::Any),
    ]
    .map(|(address, value)| Doorbell { address, value });
    let controller = guest.vm.clone().doorbells().unwrap();
    for (doorbell, event) in doorbells.into_iter().zip(&events) {
        controller.add_doorbell(doorbell, event).unwrap();
        assert!(controller.add_doorbell(doorbell, event).is_err());
    }

    let not_rung = Access::MemoryWrite(DEVICE.into(), vec![2, 0]);
    assert_eq!(guest.run(), [not_rung]);
    let signalled = events.each_ref().map(|event| event.read().is_ok());
    assert_eq!(signalled, [true, false, true]);
    for (doorbell, event) in doorbells.into_iter().zip(&events) {
        controller.remove_doorbell(doorbell, event).unwrap();
        assert!(controller.remove_doorbell(doorbell, event).is_err());
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_signalled_event_interrupts_the_guest() {
    let mut guest = Guest::new(&[
        &[0x66, 0xc7, 0x06, 0xf0, 0x00, 0xff, 0x01, 0x00, 0x00], // mov dword [0xf0], 0x1ff
        &[0xfb],                                                 // sti
        &[0xf4],                                                 // hlt
        &[0xeb, 0xfd],                                           // jmp to hlt
    ]);
    // The data segment points to the local APIC, which the code enables.
    let mut system = guest.vcpu.system_registers().unwrap();
    system.ds.base = 0xfee0_0000;
    guest.vcpu.set_system_registers(&system).unwrap();

    // The handler of vector 0x40 is at 0x1800. It writes to a port, and ends the guest.
    let handler = GuestAddress::new(0x1800);
    let vector_entry = GuestAddress::new(0x40 * 4);
    guest
        .memory
        .write(vector_entry, &[0x00_u8, 0x18, 0, 0])
        .unwrap();
    let end = [0x2e, 0x0f, 0x01, 0x1e, 0x00, 0x20, 0xcc]; // lidt [cs:0x2000]; int3
    let code = [&[0xe6, 0x42][..], &end].concat(); // out 0x42, al
    guest.memory.write_bytes(handler, &code).unwrap();

    let event = EventFd::new(EFD_NONBLOCK).unwrap();
    let message = InterruptMessage {
        address: 0xfee0_0000,
        data: 0x40,
        device_id: 0,
    };
    let gsi = Gsi(30);
    guest
        .vm
        .lines()
        .unwrap()
        .set_interrupt_routes(&[InterruptRoute { gsi, message }])
        .unwrap();
    guest
        .vm
        .lines()
        .unwrap()
        .connect_interrupt(gsi, &event)
        .unwrap();

    let accesses = std::thread::scope(|scope| {
        let vcpu = &mut guest.vcpu;
        let running = scope.spawn(move || {
            let devices = Recorder::default();
            assert_eq!(vcpu.run(&devices).unwrap(), VcpuStop::TripleFault);
            devices.0.into_inner().unwrap()
        });
        // An interrupt is lost if it arrives before the guest has enabled the APIC.
        while !running.is_finished() {
            event.write(1).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        running.join().unwrap()
    });
    assert!(matches!(accesses.as_slice(), [Access::PortWrite(0x42, _)]));
    guest
        .vm
        .lines()
        .unwrap()
        .disconnect_interrupt(gsi, &event)
        .unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn written_pages_are_recorded() {
    let code: &[&[u8]] = &[
        &[0xc6, 0x06, 0x00, 0x30, 0x01], // mov byte [0x3000], 1
        &[0xc6, 0x06, 0xff, 0x5f, 0x01], // mov byte [0x5fff], 1
        END,
    ];
    let mut guest = Guest::new(code);
    assert!(
        guest
            .vm
            .written_page_recorder()
            .unwrap()
            .take_written_pages()
            .is_err()
    );
    guest
        .vm
        .written_page_recorder()
        .unwrap()
        .track_written_pages()
        .unwrap();
    guest.run();
    let written = guest
        .vm
        .written_page_recorder()
        .unwrap()
        .take_written_pages()
        .unwrap();
    assert_eq!(written.len(), 1);
    // The guest only reads the pages with its code and the empty table (bits 1 and 2), so the
    // result may or may not contain them.
    assert_eq!(written[0].pages[0] & !0b110, 0b10_1000);
    assert_eq!(
        guest
            .vm
            .written_page_recorder()
            .unwrap()
            .take_written_pages()
            .unwrap()[0]
            .pages,
        [0]
    );
    guest
        .vm
        .written_page_recorder()
        .unwrap()
        .stop_tracking_written_pages()
        .unwrap();
    assert!(
        guest
            .vm
            .written_page_recorder()
            .unwrap()
            .take_written_pages()
            .is_err()
    );
}

#[test]
#[ignore = "needs a lab host"]
fn only_writes_to_read_only_memory_are_forwarded() {
    let code: &[&[u8]] = &[
        &[0xa0, 0x04, 0x80],             // mov al, [0x8004]
        &[0xa2, 0x00, 0x30],             // mov [0x3000], al
        &[0xc6, 0x06, 0x05, 0x80, 0x01], // mov byte [0x8005], 1
        END,
    ];
    let page = RamRange {
        start: GuestAddress::new(DEVICE.into()),
        size: ByteSize::from_kib(4),
    };
    let shown = GuestMemory::new(&[page], Backing::Private).unwrap();
    let byte = GuestAddress::new(0x8004);
    shown.write(byte, &[0x77_u8, 0]).unwrap();

    let mut guest = Guest::new(code);
    guest.vm.add_read_only_memory(&shown).unwrap();
    assert!(guest.vm.add_read_only_memory(&shown).is_err());
    // The recording of written pages covers only RAM.
    guest
        .vm
        .written_page_recorder()
        .unwrap()
        .track_written_pages()
        .unwrap();
    let write = Access::MemoryWrite(0x8005, vec![1]);
    assert_eq!(guest.run(), std::slice::from_ref(&write));
    assert_eq!(
        guest
            .vm
            .written_page_recorder()
            .unwrap()
            .take_written_pages()
            .unwrap()
            .len(),
        1
    );
    let answer: u8 = guest.memory.read(GuestAddress::new(0x3000)).unwrap();
    assert_eq!(answer, 0x77);
    assert_eq!(shown.read::<[u8; 2]>(byte).unwrap(), [0x77, 0]);

    let mut guest = Guest::new(code);
    guest.vm.add_read_only_memory(&shown).unwrap();
    guest.vm.remove_read_only_memory(&shown).unwrap();
    assert!(guest.vm.remove_read_only_memory(&shown).is_err());
    assert_eq!(guest.run(), [Access::MemoryRead(0x8004, 1), write]);
}

#[test]
#[ignore = "needs a lab host"]
fn memory_remains_mapped_until_the_last_vcpu_is_dropped() {
    let mut guest = Guest::new(&[&[0xe6, 0x42], END]); // out 0x42, al
    let empty = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib(4),
    };
    guest.memory = GuestMemory::new(&[empty], Backing::Memfd).unwrap();
    let overlapping = guest.vm.add_memory(&guest.memory);
    assert!(matches!(overlapping, Err(HypervisorError::Refused { .. })));
    guest.vm = Kvm::open().unwrap().create_vm().unwrap().into();
    assert_eq!(guest.run().len(), 1);
}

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
    let apart = copy
        .vm
        .clock()
        .unwrap()
        .guest
        .abs_diff(source.vm.clock().unwrap().guest);
    println!("the clocks of the VMs are {apart:?} apart");
    assert!(apart < Duration::from_millis(5), "{apart:?}");

    // The copy does not repeat the write to port 0x44, and its registers have the saved values.
    assert_eq!(copy.run(), [Access::PortWrite(0x43, vec![0x12])]);
    assert_eq!(source.run(), [Access::PortWrite(0x43, vec![0x12])]);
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

#[test]
#[ignore = "needs a lab host"]
fn a_guest_can_access_only_plugged_blocks() {
    let mut guest = Guest::new(&[
        &[0xb8, 0x00, 0x10],             // mov ax, 0x1000
        &[0x8e, 0xc0],                   // mov es, ax
        &[0x26, 0xa2, 0x05, 0x00],       // mov es:[0x0005], al
        &[0x26, 0xc6, 0x06, 0x07, 0x00], // mov byte es:[0x0007], 9
        &[0x09],
        &[0x26, 0xa0, 0x05, 0x10], // mov al, es:[0x1005]
        END,
    ]);
    let block = |address| RamRange {
        start: GuestAddress::new(address),
        size: MORE_RAM.block_size,
    };
    let (first, second) = (block(0x1_0000), block(0x1_1000));
    let vm = &guest.vm;
    assert!(vm.plug_memory(&guest.memory, first).is_err());
    vm.written_page_recorder()
        .unwrap()
        .track_written_pages()
        .unwrap();
    for block in [first, second] {
        guest.memory.plug(block).unwrap();
        vm.plug_memory(&guest.memory, block).unwrap();
    }
    vm.unplug_memory(second).unwrap();
    assert!(vm.unplug_memory(second).is_err());
    guest.memory.unplug(second).unwrap();

    assert_eq!(guest.run(), [Access::MemoryRead(0x1_1005, 1)]);
    let written = GuestAddress::new(0x1_0007);
    assert_eq!(guest.memory.read::<u8>(written).unwrap(), 9);
    // Writes are also recorded in memory that was plugged later.
    let written = guest
        .vm
        .written_page_recorder()
        .unwrap()
        .take_written_pages()
        .unwrap();
    let pages = written.iter().find(|written| written.range == first);
    assert_eq!(pages.unwrap().pages, [1]);
}

/// The number of the exception that a breakpoint instruction causes.
const BREAKPOINT: u32 = 3;

/// The number of the exception of steps, hardware breakpoints and watchpoints.
const DEBUG: u32 = 1;

/// The bit of DR6 for a single step.
const STEP: u64 = 1 << 14;

/// Settings without steps and hardware breakpoints.
const CONTINUE: Debugging = Debugging {
    motion: Motion::Continue,
    hardware: &[],
    exception: None,
};

impl Guest {
    /// Runs the guest with these settings until a trap. Returns the exception, the relevant bits
    /// of DR6, and the offset of the next instruction.
    fn run_to_trap(&mut self, debugging: &Debugging) -> (u32, u64, u64) {
        self.vcpu.set_debugging(Some(debugging)).unwrap();
        let stop = self.vcpu.run(&Recorder::default()).unwrap();
        let VcpuStop::Trap(Trap::X86_64 { exception, dr6 }) = stop else {
            unreachable!("not a trap: {stop:?}");
        };
        let rip = self.vcpu.general_registers().unwrap().rip;
        (exception, dr6 & 0x400f, rip - CODE.as_u64())
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_debugger_stops_at_instructions_and_accesses() {
    let mut guest = Guest::new(&[
        &[0x90, 0x90],             // nop; nop
        &[0xa2, 0x00, 0x30],       // mov [0x3000], al
        &[0xa0, 0x02, 0x30],       // mov al, [0x3002]
        &[0xe6, 0x10, 0x90, 0xcc], // out 0x10, al; nop; int3
        END,
    ]);
    let step = Debugging {
        motion: Motion::Step,
        ..CONTINUE
    };
    assert_eq!(guest.run_to_trap(&step), (DEBUG, STEP, 1));
    let hardware = |address, length, access| HardwareBreakpoint {
        address,
        length,
        access,
    };
    let breakpoints = [
        hardware(CODE.as_u64() + 2, 1, Watched::Execute),
        hardware(0x3000, 1, Watched::Write),
        hardware(0x3002, 2, Watched::ReadWrite),
    ];
    let run = Debugging {
        hardware: &breakpoints,
        ..CONTINUE
    };
    assert_eq!(guest.run_to_trap(&run), (DEBUG, 1, 2));
    // An execution breakpoint stops the vCPU before the instruction, and the others after it.
    let without_first = [
        hardware(0x3000, 1, Watched::Write),
        hardware(0x3002, 2, Watched::ReadWrite),
    ];
    let run = Debugging {
        hardware: &without_first,
        ..CONTINUE
    };
    assert_eq!(guest.run_to_trap(&run), (DEBUG, 1, 5));
    assert_eq!(guest.run_to_trap(&run), (DEBUG, 2, 8));
    // A step over an instruction that needs a device.
    assert_eq!(guest.run_to_trap(&step), (DEBUG, STEP, 10));
    assert_eq!(guest.run_to_trap(&CONTINUE), (BREAKPOINT, 0, 11));

    // Without a debugger, the guest handles its own exceptions.
    guest.vcpu.set_debugging(None).unwrap();
    let mut registers = guest.vcpu.general_registers().unwrap();
    registers.rip += 1;
    guest.vcpu.set_general_registers(&registers).unwrap();
    assert_eq!(guest.run(), []);
}

#[test]
#[ignore = "needs a lab host"]
fn an_exception_returns_to_the_guest() {
    // The handlers are at 0x4000 and 0x4010, and write to different ports.
    let mut guest = Guest::new(&[&[0xcc, 0x90], END]);
    guest.write_handler(BREAKPOINT, 0x4000, 0x11, INT3);
    guest.write_handler(DEBUG, 0x4010, 0x12, INT3);
    assert_eq!(guest.run_to_trap(&CONTINUE), (BREAKPOINT, 0, 0));
    for (exception, port) in [
        (Exception::Breakpoint, 0x11),
        (Exception::Debug(STEP), 0x12),
    ] {
        let debugging = Debugging {
            exception: Some(exception),
            ..CONTINUE
        };
        guest.vcpu.set_debugging(Some(&debugging)).unwrap();
        let devices = Recorder::default();
        // The handler ends with a breakpoint instruction.
        let stop = guest.vcpu.run(&devices).unwrap();
        assert!(matches!(stop, VcpuStop::Trap(_)), "{stop:?}");
        let accesses = devices.0.into_inner().unwrap();
        assert_eq!(accesses, [Access::PortWrite(port, vec![0])]);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn an_exception_outlives_the_settings_of_the_debugger() {
    let mut guest = Guest::new(&[&[0x90], END]);
    guest.write_handler(DEBUG, 0x4010, 0x12, IRET);
    let step = Debugging {
        motion: Motion::Step,
        ..CONTINUE
    };
    assert_eq!(guest.run_to_trap(&step), (DEBUG, STEP, 1));
    let debugging = Debugging {
        exception: Some(Exception::Debug(STEP)),
        ..CONTINUE
    };
    guest.vcpu.set_debugging(Some(&debugging)).unwrap();
    guest.vcpu.set_debugging(None).unwrap();
    assert_eq!(guest.run(), [Access::PortWrite(0x12, vec![0])]);
}

/// The instruction `int3`.
const INT3: u8 = 0xcc;

/// The instruction `iret`.
const IRET: u8 = 0xcf;

impl Guest {
    /// Writes an exception handler that writes to a port, and ends with an instruction of one byte.
    fn write_handler(&self, exception: u32, address: u16, port: u8, last: u8) {
        let entry = [address.to_le_bytes(), [0, 0]].concat();
        let entry_address = GuestAddress::new(u64::from(exception) * 4);
        self.memory.write_bytes(entry_address, &entry).unwrap();
        let handler = [0xe6, port, last]; // out PORT, al
        let address = GuestAddress::new(address.into());
        self.memory.write_bytes(address, &handler).unwrap();
    }
}
