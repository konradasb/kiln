//! Starts of a withheld vCPU, which have no effect, also after the guest may use it.

use std::sync::Arc;
use std::thread::{sleep, yield_now};
use std::time::{Duration, Instant};

use kiln_hypervisor::{CpuidLeaf, GeneralRegisters, Hypervisor, Vcpu, Vm};
use kiln_kvm::Kvm;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use kiln_vmm::{Devices, PauseProgress, PausedVcpus};

/// The address of the code of the first vCPU.
const CODE: u64 = 0x1000;

/// The address of the code of the second vCPU: the vector 2 of the start interrupt.
const SECOND_CODE: u64 = 0x2000;

/// The number of starts of the second vCPU that the host has requested. The first vCPU sets it to
/// zero after a start.
const REQUEST: GuestAddress = GuestAddress::new(0x3000);

/// The counter of the second vCPU.
const COUNTER: GuestAddress = GuestAddress::new(0x3004);

/// Starts all other vCPUs whenever the host requests this. Firmware also addresses all others,
/// because it does not know their number.
const START_OTHERS: &[u8] = &[
    0x66, 0xb9, 0x30, 0x08, 0x00, 0x00, // mov ecx, 0x830 (the interrupt command register)
    0x66, 0x31, 0xd2, // xor edx, edx
    0x80, 0x3e, 0x00, 0x30, 0x00, // wait: cmp byte [0x3000], 0
    0x74, 0xf9, // je wait
    0x66, 0xb8, 0x00, 0x45, 0x0c, 0x00, // mov eax, 0xc4500 (INIT)
    0x0f, 0x30, // wrmsr
    0x66, 0xb8, 0x02, 0x46, 0x0c, 0x00, // mov eax, 0xc4602 (the start at vector 2)
    0x0f, 0x30, // wrmsr
    0xc6, 0x06, 0x00, 0x30, 0x00, // mov byte [0x3000], 0
    0xeb, 0xe2, // jmp wait
];

/// `inc dword [0x3004]` in a loop.
const COUNT: &[u8] = &[0x66, 0xff, 0x06, 0x04, 0x30, 0xeb, 0xf9];

/// A guest with two vCPUs, of which only the first one starts itself.
struct Guest {
    memory: GuestMemory,
    _vm: Box<dyn Vm>,
}

impl Guest {
    /// Creates the guest and its vCPUs.
    fn new() -> (Self, PausedVcpus) {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_kib(32),
        };
        let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
        for (address, code) in [(CODE, START_OTHERS), (SECOND_CODE, COUNT)] {
            memory
                .write_bytes(GuestAddress::new(address), code)
                .unwrap();
        }
        let vm = Kvm::open().unwrap().create_vm().unwrap();
        vm.add_memory(&memory).unwrap();
        let vcpus = vec![first_vcpu(&*vm), vm.create_vcpu(1).unwrap()];
        // The guest causes no events.
        let vcpus = PausedVcpus::start(vcpus, &Arc::new(Devices::default()), drop);
        (Self { memory, _vm: vm }, vcpus.unwrap())
    }

    /// Makes the first vCPU start the second one.
    #[track_caller]
    fn start_second(&self) {
        self.memory.write(REQUEST, &1_u32).unwrap();
        wait_until(|| self.memory.read::<u32>(REQUEST).unwrap() == 0);
    }

    /// Returns the counter of the second vCPU.
    fn count(&self) -> u32 {
        self.memory.read(COUNTER).unwrap()
    }
}

/// Creates a vCPU that starts at the code in real mode, with a local APIC in x2APIC mode.
fn first_vcpu(vm: &dyn Vm) -> Box<dyn Vcpu> {
    /// The CPUID feature x2APIC.
    const X2APIC: u32 = 1 << 21;
    /// The bits of the APIC base address register that select this mode.
    const X2APIC_MODE: u64 = 0xc00;
    let vcpu = vm.create_vcpu(0).unwrap();
    let features = CpuidLeaf {
        function: 1,
        index: None,
        eax: 0,
        ebx: 0,
        ecx: X2APIC,
        edx: 0,
    };
    vcpu.set_cpuid(&[features]).unwrap();
    let mut system = vcpu.system_registers().unwrap();
    system.cs.base = 0;
    system.cs.selector = 0;
    system.apic_base |= X2APIC_MODE;
    vcpu.set_system_registers(&system).unwrap();
    let registers = GeneralRegisters {
        rip: CODE,
        rflags: 2,
        ..Default::default()
    };
    vcpu.set_general_registers(&registers).unwrap();
    vcpu
}

/// Waits until a condition is met.
#[track_caller]
fn wait_until(is_met: impl Fn() -> bool) {
    let started = Instant::now();
    while !is_met() {
        assert!(started.elapsed() < Duration::from_secs(5), "no change");
        yield_now();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_start_of_a_withheld_vcpu_has_no_effect_later() {
    let (guest, mut vcpus) = Guest::new();
    vcpus.withhold_except(|index| index == 0).unwrap();
    let mut vcpus = vcpus.resume_only(|index| index == 0).unwrap();
    for _ in 0..20 {
        guest.start_second();
        let before = guest.count();
        vcpus.withhold_except(|_| true).unwrap();
        vcpus.run_only(|_| true).unwrap();
        sleep(Duration::from_millis(5));
        assert_eq!(guest.count(), before);

        guest.start_second();
        wait_until(|| guest.count() != before);
        while vcpus.run_only(|index| index == 0).unwrap() == PauseProgress::Waiting {}
        vcpus.withhold_except(|index| index == 0).unwrap();
    }
}
