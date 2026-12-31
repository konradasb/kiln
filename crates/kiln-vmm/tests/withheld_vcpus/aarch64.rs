//! Starts of a withheld vCPU, which receive an error.

use std::sync::Arc;
use std::thread::yield_now;
use std::time::{Duration, Instant};

use kiln_hypervisor::{GicAddresses, Hypervisor, RegisterId, VcpuStart, Vm};
use kiln_kvm::Kvm;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use kiln_vmm::{Devices, PauseProgress, PausedVcpus, RunningVcpus};

/// The start of RAM, which contains the code of the first vCPU.
const RAM: u64 = 0x4000_0000;

/// The code of the second vCPU.
const SECOND_CODE: u64 = RAM + 0x1000;

/// The response to the last start of the second vCPU.
const RESPONSE: GuestAddress = GuestAddress::new(RAM + 0x3000);

/// The number of starts of the second vCPU.
const STARTS: GuestAddress = GuestAddress::new(RAM + 0x3008);

/// The counter of the second vCPU.
const COUNTER: GuestAddress = GuestAddress::new(RAM + 0x3010);

/// The number of successful starts of the second vCPU.
const SUCCESSES: GuestAddress = GuestAddress::new(RAM + 0x3018);

/// The response of PSCI to the start of a vCPU that is powered on.
const ALREADY_ON: i64 = -4;

/// Starts the second vCPU in a loop, and records the last response and the successes.
const START_SECOND: &[u32] = &[
    0xd2a8_0009, // mov x9, RAM
    0xf286_0009, // movk x9, 0x3000
    0xd280_000a, // mov x10, 0
    0xd280_000b, // mov x11, 0
    0xd2b8_8000, // loop: mov x0, 0xc4000000
    0xf280_0060, // movk x0, 0x3 (CPU_ON)
    0xd280_0021, // mov x1, 1 (the affinity)
    0xd2a8_0002, // mov x2, RAM
    0xf282_0002, // movk x2, 0x1000
    0xd280_0003, // mov x3, 0
    0xd400_0002, // hvc 0
    0xf900_0120, // str x0, [x9]
    0xb500_0060, // cbnz x0, next
    0x9100_056b, // add x11, x11, 1
    0xf900_0d2b, // str x11, [x9, 24]
    0x9100_054a, // next: add x10, x10, 1
    0xf900_052a, // str x10, [x9, 8]
    0x17ff_fff3, // b loop
];

/// Counts in a loop.
const COUNT: &[u32] = &[
    0xd2a8_0009, // mov x9, RAM
    0xf286_0009, // movk x9, 0x3000
    0xf940_092a, // loop: ldr x10, [x9, 16]
    0x9100_054a, // add x10, x10, 1
    0xf900_092a, // str x10, [x9, 16]
    0x17ff_fffd, // b loop
];

/// A guest whose first vCPU starts the second one repeatedly.
struct Guest {
    memory: GuestMemory,
    vm: Box<dyn Vm>,
}

impl Guest {
    /// Creates the guest and its vCPUs.
    fn new() -> (Self, PausedVcpus) {
        let ram = RamRange {
            start: GuestAddress::new(RAM),
            size: ByteSize::from_mib(1),
        };
        let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
        for (address, code) in [(RAM, START_SECOND), (SECOND_CODE, COUNT)] {
            let bytes: Vec<_> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
            memory
                .write_bytes(GuestAddress::new(address), &bytes)
                .unwrap();
        }
        let vm = Kvm::open().unwrap().create_vm().unwrap();
        vm.add_memory(&memory).unwrap();
        let first = vm.create_vcpu(0).unwrap();
        first.initialise(VcpuStart::Running).unwrap();
        first
            .set_register(RegisterId::PROGRAM_COUNTER, RAM)
            .unwrap();
        let second = vm.create_vcpu(1).unwrap();
        second.initialise(VcpuStart::PoweredOff).unwrap();
        let addresses = GicAddresses {
            distributor: GuestAddress::new(0x0800_0000),
            redistributors: GuestAddress::new(0x080a_0000),
            message_controller: GuestAddress::new(0x0810_0000),
        };
        vm.start_interrupt_controller(&addresses).unwrap();
        let devices = Arc::new(Devices::default());
        // The guest causes no events.
        let vcpus = PausedVcpus::start(vec![first, second], &devices, drop);
        (Self { memory, vm }, vcpus.unwrap())
    }

    /// Returns a value in the memory of the guest.
    fn value(&self, address: GuestAddress) -> u64 {
        self.memory.read(address).unwrap()
    }

    /// Waits until a value in the memory of the guest changes.
    #[track_caller]
    fn wait_for_change(&self, address: GuestAddress) {
        let (before, started) = (self.value(address), Instant::now());
        while self.value(address) == before {
            assert!(started.elapsed() < Duration::from_secs(5), "no change");
            yield_now();
        }
    }

    /// Returns the response to a start of the second vCPU from now on.
    #[track_caller]
    fn response(&self) -> i64 {
        // The first of the two starts may have been before this call.
        self.wait_for_change(STARTS);
        self.wait_for_change(STARTS);
        self.memory.read(RESPONSE).unwrap()
    }

    /// Makes the second vCPU available, and checks that the guest can start it.
    #[track_caller]
    fn offer_second(&self, vcpus: &mut RunningVcpus) {
        let successes = self.value(SUCCESSES);
        vcpus.withhold_except(|_| true).unwrap();
        vcpus.run_only(|_| true).unwrap();
        self.wait_for_change(COUNTER);
        assert_eq!(self.response(), ALREADY_ON);
        assert_eq!(self.value(SUCCESSES), successes + 1);
    }

    /// Withholds the second vCPU.
    fn withhold_second(vcpus: &mut RunningVcpus) {
        while vcpus.run_only(|index| index == 0).unwrap() == PauseProgress::Waiting {}
        vcpus.withhold_except(|index| index == 0).unwrap();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_cannot_start_a_withheld_vcpu() {
    let (guest, mut vcpus) = Guest::new();
    vcpus.withhold_except(|index| index == 0).unwrap();
    let mut vcpus = vcpus.resume_only(|index| index == 0).unwrap();
    assert_eq!(guest.response(), ALREADY_ON);
    assert_eq!(guest.value(SUCCESSES), 0);
    for _ in 0..20 {
        guest.offer_second(&mut vcpus);
        Guest::withhold_second(&mut vcpus);
        let before = [COUNTER, SUCCESSES].map(|address| guest.value(address));
        assert_eq!(guest.response(), ALREADY_ON);
        let after = [COUNTER, SUCCESSES].map(|address| guest.value(address));
        assert_eq!(after, before);
    }
}

/// A snapshot contains a withheld vCPU as powered off, and a reset keeps it withheld.
#[test]
#[ignore = "needs a lab host"]
fn a_reset_and_a_snapshot_respect_a_withheld_vcpu() {
    let (guest, mut vcpus) = Guest::new();
    let clock = guest.vm.clock().unwrap();
    let (initial, _) = vcpus.states(clock).unwrap();
    vcpus.withhold_except(|index| index == 0).unwrap();
    let (withheld, _) = vcpus.states(clock).unwrap();
    assert_eq!(withheld[1], initial[1]);

    let vcpus = vcpus.reset(|_| Ok(())).unwrap();
    let mut vcpus = vcpus.resume_only(|index| index == 0).unwrap();
    assert_eq!(guest.response(), ALREADY_ON);
    guest.offer_second(&mut vcpus);
    let mut vcpus = vcpus.pause().unwrap();
    let (running, _) = vcpus.states(clock).unwrap();
    assert_ne!(running[1], initial[1]);
    // The next guest starts with fewer vCPUs.
    vcpus.withhold_except(|index| index == 0).unwrap();
    let vcpus = vcpus.reset(|_| Ok(())).unwrap();
    let vcpus = vcpus.resume_only(|index| index == 0).unwrap();
    assert_eq!(guest.response(), ALREADY_ON);
    drop(vcpus);
}
