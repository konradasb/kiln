//! Tests of the Hyper-V interface with minimal guests in real mode, which access its registers.
//!
//! A guest ends with a triple fault: its interrupt table is empty, so each exception is one.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::sync::atomic::{AtomicU32, Ordering};

use kiln_hypervisor::{
    CpuidLeaf, DeviceAccess, GeneralRegisters, HYPER_V_INTERFACE, HYPER_V_SIGNATURE, HostFeatures,
    Hypervisor, Vcpu, VcpuStop, Vm,
};
use kiln_kvm::Kvm;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

/// The address of the guest code.
const CODE: GuestAddress = GuestAddress::new(0x1000);

/// `lidt [0x2000]`, which loads an empty table, because the memory contains zeros.
const NO_INTERRUPTS: &[u8] = &[0x0f, 0x01, 0x1e, 0x00, 0x20];

/// `out 0x80, al`.
const SIGNAL: &[u8] = &[0xe6, 0x80];

/// `int3`.
const END: &[u8] = &[0xcc];

/// The registers of the interface in this test, with values that a guest can write.
const VALUES: [(u32, u64); 7] = [
    // The identity of the guest system, which enables the interface.
    (0x4000_0000, 0x0001_0a00_0000_4563),
    // The pages for events and messages.
    (0x4000_0082, 0x4001),
    (0x4000_0083, 0x5001),
    // A masked interrupt source with vector 0x50.
    (0x4000_0093, 0x1_0050),
    // The last timer: disabled, with a count, for this interrupt source.
    (0x4000_00b6, 0x3_0000),
    (0x4000_00b7, 1234),
    // The first detail of a crash.
    (0x4000_0100, 0xdead_beef),
];

/// Counts the reports of crashes, and the writes to ports.
#[derive(Default)]
struct Counts {
    crashes: AtomicU32,
    signals: AtomicU32,
}

impl DeviceAccess for Counts {
    fn read_port(&self, _port: u16, _data: &mut [u8]) {}

    fn write_port(&self, _port: u16, _data: &[u8]) {
        self.signals.fetch_add(1, Ordering::Relaxed);
    }

    fn read_memory(&self, _address: GuestAddress, _data: &mut [u8]) {}

    fn write_memory(&self, _address: GuestAddress, _data: &[u8]) {}

    fn end_interrupt(&self, _vector: u8) {}

    fn report_crash(&self) {
        self.crashes.fetch_add(1, Ordering::Relaxed);
    }
}

/// Whether a guest has the Hyper-V interface.
#[derive(Clone, Copy)]
enum Interface {
    Present,
    Absent,
}

/// A VM with 32 KiB of RAM, and one vCPU at the start of the code.
struct Guest {
    memory: GuestMemory,
    _vm: Box<dyn Vm>,
    vcpu: Box<dyn Vcpu>,
}

impl Guest {
    fn new(interface: Interface, code: &[Vec<u8>]) -> Self {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_kib(32),
        };
        let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
        memory.write_bytes(CODE, &code.concat()).unwrap();
        let kvm = Kvm::open().unwrap();
        assert!(kvm.offers_hyper_v());
        let vm = kvm.create_vm().unwrap();
        vm.add_memory(&memory).unwrap();
        let vcpu = vm.create_vcpu(0).unwrap();
        let mut leaves = kvm.supported_cpuid().unwrap();
        if matches!(interface, Interface::Present) {
            leaves.retain(|leaf| leaf.function >> 8 != 0x0040_0000);
            let leaf = |function, eax, edx| CpuidLeaf {
                function,
                index: None,
                eax,
                ebx: 0,
                ecx: 0,
                edx,
            };
            leaves.extend([
                leaf(0x4000_0000, 0x4000_0005, 0),
                leaf(HYPER_V_INTERFACE, HYPER_V_SIGNATURE, 0),
                leaf(0x4000_0003, 0xaff, 1 << 10),
            ]);
        }
        vcpu.set_cpuid(&leaves).unwrap();
        let mut system = vcpu.system_registers().unwrap();
        system.cs.base = 0;
        system.cs.selector = 0;
        vcpu.set_system_registers(&system).unwrap();
        vcpu.set_general_registers(&GeneralRegisters {
            rip: CODE.as_u64(),
            rflags: 2,
            ..Default::default()
        })
        .unwrap();
        Self {
            memory,
            _vm: vm,
            vcpu,
        }
    }

    /// Runs the guest until its end.
    fn run(&mut self) -> Counts {
        let counts = Counts::default();
        assert_eq!(self.vcpu.run(&counts).unwrap(), VcpuStop::TripleFault);
        counts
    }

    /// Returns the registers of the test.
    fn values(&self) -> Vec<(u32, Option<u64>)> {
        let state = self.vcpu.state().unwrap();
        let values = VALUES.iter();
        values
            .map(|(index, _)| (*index, state.model_register(*index)))
            .collect()
    }
}

/// Returns the instructions that write a register: `mov ecx`, `mov eax`, `mov edx`, `wrmsr`.
fn write(index: u32, value: u64) -> Vec<u8> {
    let [low, high] = [value & 0xffff_ffff, value >> 32].map(|half| u32::try_from(half).unwrap());
    let mut code = Vec::new();
    for (register, number) in [(0xb9, index), (0xb8, low), (0xba, high)] {
        code.extend([0x66, register]);
        code.extend(number.to_le_bytes());
    }
    code.extend([0x0f, 0x30]);
    code
}

/// Returns the code of a guest between its start and its end.
fn code(instructions: impl IntoIterator<Item = Vec<u8>>) -> Vec<Vec<u8>> {
    let mut code = vec![NO_INTERRUPTS.to_vec()];
    code.extend(instructions);
    code.extend([SIGNAL.to_vec(), END.to_vec()]);
    code
}

#[test]
#[ignore = "needs a lab host"]
fn the_state_contains_all_registers_of_the_interface() {
    let writes = VALUES.map(|(index, value)| write(index, value));
    let mut guest = Guest::new(Interface::Present, &code(writes));
    assert_eq!(guest.run().signals.into_inner(), 1);
    let expected = VALUES.map(|(index, value)| (index, Some(value)));
    assert_eq!(guest.values(), expected);

    let restored = Guest::new(Interface::Present, &[]);
    restored
        .vcpu
        .set_state(&guest.vcpu.state().unwrap())
        .unwrap();
    assert_eq!(restored.values(), expected);
}

#[test]
#[ignore = "needs a lab host"]
fn the_clock_page_is_valid_also_in_a_restored_vm() {
    const PAGE: GuestAddress = GuestAddress::new(0x6000);
    // The page starts with a sequence number, which is 0 if the page is invalid. After 4 other
    // bytes follows the factor from the TSC to units of 100 ns.
    let clock = |guest: &Guest| {
        let mut page = [0; 16];
        guest.memory.read_bytes(PAGE, &mut page).unwrap();
        let sequence = u32::from_le_bytes(*page.first_chunk().unwrap());
        (sequence, u64::from_le_bytes(*page.last_chunk().unwrap()))
    };
    let enable = [
        write(0x4000_0000, 1),
        write(0x4000_0021, PAGE.as_u64() | 1),
        SIGNAL.to_vec(),
    ];
    let mut guest = Guest::new(Interface::Present, &code(enable));
    let state = guest.vcpu.state().unwrap();
    assert_eq!(guest.run().signals.into_inner(), 2);
    let (sequence, factor) = clock(&guest);
    assert!(sequence != 0 && factor != 0, "{sequence}, {factor}");

    let mut restored = Guest::new(Interface::Present, &code([]));
    let page = guest
        .vcpu
        .state()
        .unwrap()
        .model_register(0x4000_0021)
        .unwrap();
    assert_eq!(page, PAGE.as_u64() | 1);
    // The restored guest runs from the start of its code.
    let mut saved = state;
    saved.set_model_register(0x4000_0000, 1);
    saved.set_model_register(0x4000_0021, page);
    restored.vcpu.set_state(&saved).unwrap();
    restored.run();
    let (sequence, restored_factor) = clock(&restored);
    assert!(sequence != 0, "the page is invalid");
    assert_eq!(restored_factor, factor);
}

#[test]
#[ignore = "needs a lab host"]
fn a_crash_is_reported_and_the_guest_continues() {
    let notify = 1 << 63;
    let report = [write(0x4000_0000, 1), write(0x4000_0105, notify)];
    let counts = Guest::new(Interface::Present, &code(report)).run();
    assert_eq!(counts.crashes.into_inner(), 1);
    assert_eq!(counts.signals.into_inner(), 1);
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_can_reset_the_machine() {
    let reset = [write(0x4000_0000, 1), write(0x4000_0003, 1)];
    let mut guest = Guest::new(Interface::Present, &code(reset));
    let stop = guest.vcpu.run(&Counts::default()).unwrap();
    assert_eq!(stop, VcpuStop::Reset);
}

#[test]
#[ignore = "needs a lab host"]
fn undeclared_registers_do_not_exist() {
    // The control of KVM's synthetic debugger.
    let debugger = [write(0x4000_0000, 1), write(0x4000_00f1, 0)];
    let counts = Guest::new(Interface::Present, &code(debugger)).run();
    assert_eq!(counts.signals.into_inner(), 0);
    let identity = [write(0x4000_0000, 1)];
    let counts = Guest::new(Interface::Absent, &code(identity)).run();
    assert_eq!(counts.signals.into_inner(), 0);
}
