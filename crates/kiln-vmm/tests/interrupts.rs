//! Interrupts for a minimal guest on KVM, through the I/O APIC and MSI-X.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use kiln_hypervisor::{
    DescriptorTable, GeneralRegisters, Hypervisor, Segment, SystemRegisters, Vcpu, Vm,
};
use kiln_interrupts::{InterruptRouter, InterruptSignal, IoApic, IoApicState};
use kiln_kvm::Kvm;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_pci::{Msix, MsixState, Slot};
use kiln_units::{ByteSize, GuestAddress};
use kiln_vmm::{Devices, PausedVcpus, RunningVcpus};

/// Enables the local APIC, routes pin 4 of the I/O APIC to vector 0x40, and waits for interrupts in
/// a loop.
const MAIN: &[u8] = &[
    0xc7, 0x05, 0xf0, 0x00, 0xe0, 0xfe, 0xff, 0x01, 0x00, 0x00, // mov [fee000f0], 1ff
    0xc7, 0x05, 0x00, 0x00, 0xc0, 0xfe, 0x18, 0x00, 0x00, 0x00, // mov [fec00000], 18
    0xc7, 0x05, 0x10, 0x00, 0xc0, 0xfe, 0x40, 0x00, 0x00, 0x00, // mov [fec00010], 40
    0xfb, // sti
    0xf4, // hlt
    0xeb, 0xfd, // jmp to hlt
];

/// Counts an interrupt, and signals its end.
const HANDLER: &[u8] = &[
    0xff, 0x05, 0x00, 0x30, 0x00, 0x00, // inc [3000]
    0xc7, 0x05, 0xb0, 0x00, 0xe0, 0xfe, 0x00, 0x00, 0x00, 0x00, // mov [fee000b0], 0
    0xcf, // iret
];

const MAIN_ADDRESS: u64 = 0x1000;
const HANDLER_ADDRESS: u64 = 0x1100;
const DESCRIPTORS: u64 = 0x1800;
const INTERRUPT_TABLE: u64 = 0x2000;
const COUNTER: u64 = 0x3000;
const STACK: u64 = 0x7000;

/// A guest that counts its interrupts, in 32-bit mode without paging.
struct Guest {
    memory: GuestMemory,
    router: Arc<InterruptRouter>,
    io_apic: Arc<IoApic>,
    _running: RunningVcpus,
}

impl Guest {
    /// Starts the guest, and waits for one interrupt from a pin that was raised while it was
    /// masked. Before this interrupt, the local APIC may be disabled and lose interrupts.
    fn start() -> Self {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_kib(32),
        };
        let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
        write_program(&memory);
        let vm: Arc<dyn Vm> = Arc::from(Kvm::open().unwrap().create_vm().unwrap());
        vm.add_memory(&memory).unwrap();
        let vcpu = vm.create_vcpu(0).unwrap();
        set_registers(&*vcpu);

        let router = InterruptRouter::new(vm);
        let io_apic = Arc::new(IoApic::new(&router, &IoApicState::default()).unwrap());
        io_apic.signal(4).unwrap().raise();
        let devices = Devices::default();
        let bus = &devices.memory;
        bus.insert(IoApic::ADDRESSES, io_apic.clone()).unwrap();
        let vcpus = PausedVcpus::start(vec![vcpu], &Arc::new(devices), |_| {}).unwrap();
        let guest = Self {
            memory,
            router,
            io_apic,
            _running: vcpus.resume().unwrap(),
        };
        guest.wait_for(1);
        guest
    }

    /// Returns the number of interrupts that the guest has received.
    fn count(&self) -> u32 {
        self.memory.read(GuestAddress::new(COUNTER)).unwrap()
    }

    /// Waits until the guest has received this number of interrupts.
    fn wait_for(&self, count: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.count() < count {
            assert!(Instant::now() < deadline, "{} of {count}", self.count());
        }
        assert_eq!(self.count(), count);
    }
}

/// Writes the code and the descriptor tables of the guest.
fn write_program(memory: &GuestMemory) {
    let write = |address, bytes: &[u8]| {
        let address = GuestAddress::new(address);
        memory.write_bytes(address, bytes).unwrap();
    };
    write(MAIN_ADDRESS, MAIN);
    write(HANDLER_ADDRESS, HANDLER);
    // Flat code and data segments.
    write(DESCRIPTORS + 8, &0x00cf_9b00_0000_ffff_u64.to_le_bytes());
    write(DESCRIPTORS + 16, &0x00cf_9300_0000_ffff_u64.to_le_bytes());
    // The gates of vectors 0x40 and 0x41 use the same handler.
    let gate = 0x0000_8e00_0008_0000 | HANDLER_ADDRESS;
    for vector in [0x40, 0x41] {
        write(INTERRUPT_TABLE + vector * 8, &gate.to_le_bytes());
    }
}

/// Sets the registers of a vCPU to the start of the guest code.
fn set_registers(vcpu: &dyn Vcpu) {
    let table = |base, limit| DescriptorTable { base, limit };
    let segment = |selector, attributes| Segment {
        base: 0,
        limit: u32::MAX,
        selector,
        attributes,
    };
    let system = vcpu.system_registers().unwrap();
    let data = segment(0x10, 0xc93);
    vcpu.set_system_registers(&SystemRegisters {
        cs: segment(0x08, 0xc9b),
        ds: data,
        es: data,
        ss: data,
        gdt: table(DESCRIPTORS, 23),
        idt: table(INTERRUPT_TABLE, 0x7ff),
        cr0: system.cr0 | 1,
        ..system
    })
    .unwrap();
    let registers = GeneralRegisters {
        rip: MAIN_ADDRESS,
        rsp: STACK,
        rflags: 2,
        ..Default::default()
    };
    vcpu.set_general_registers(&registers).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn an_io_apic_pin_interrupts_the_guest() {
    let guest = Guest::start();
    let signal = guest.io_apic.signal(4).unwrap();
    let started = Instant::now();
    for count in 2..=1001 {
        signal.raise();
        guest.wait_for(count);
    }
    println!("{:?} for each interrupt", started.elapsed() / 1000);
}

#[test]
#[ignore = "needs a lab host"]
fn a_masked_vector_is_delivered_when_it_is_unmasked() {
    let guest = Guest::start();
    let msix = Msix::new(&guest.router, Slot::new(1).unwrap(), &MsixState::new(1)).unwrap();
    msix.set_control(1 << 15);
    msix.write_table(0, &0xfee0_0000_u64.to_le_bytes());
    msix.write_table(8, &0x41_u32.to_le_bytes());
    let signal = msix.signal(0).unwrap();
    let is_pending = || {
        let mut bits = [0];
        msix.read_pending(0, &mut bits);
        bits == [1]
    };
    for count in 2..=101 {
        signal.raise();
        if count == 50 {
            // From now on, KVM watches an event. The pending interrupt is not lost.
            InterruptSignal::use_events([&signal]).unwrap();
        }
        assert!(is_pending());
        assert_eq!(guest.count(), count - 1);
        msix.write_table(12, &[0; 4]);
        guest.wait_for(count);
        msix.write_table(12, &[1, 0, 0, 0]);
        assert!(!is_pending());
    }
    // There is no duplicate interrupt.
    sleep(Duration::from_millis(5));
    assert_eq!(guest.count(), 101);
}
