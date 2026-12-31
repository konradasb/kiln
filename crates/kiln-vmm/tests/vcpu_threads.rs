//! Pause, resumption and end of vCPUs with minimal guests on KVM.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use kiln_bus::{BusDevice, BusRange};
use kiln_hypervisor::{GeneralRegisters, Hypervisor, Vcpu, Vm};
use kiln_kvm::Kvm;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use kiln_vmm::{Devices, PauseProgress, PausedVcpus, VcpuEvent, VcpuEventKind};

/// The address of the code of the first vCPU. That of the second one is a page later.
const CODE: u64 = 0x1000;

/// The address of the counter of the guest.
const COUNTER: GuestAddress = GuestAddress::new(0x3000);

/// `inc dword [0x3000]` in a loop.
const COUNT: &[u8] = &[0x66, 0xff, 0x06, 0x00, 0x30, 0xeb, 0xf9];

/// `hlt` without interrupts in a loop.
const HALT: &[u8] = &[0xf4, 0xeb, 0xfd];

/// Reads a port and counts the reads: `in al, 0x42` and `inc dword [0x3000]` in a loop.
const READ_PORT: &[u8] = &[0xe4, 0x42, 0x66, 0xff, 0x06, 0x00, 0x30, 0xeb, 0xf7];

/// Loads an empty interrupt table and raises an exception, which causes a reset.
const RESET: &[u8] = &[0x0f, 0x01, 0x1e, 0x00, 0x20, 0xcc];

/// A guest with 32 KiB of RAM and a vCPU for each piece of code.
struct Guest {
    memory: GuestMemory,
    _vm: Box<dyn Vm>,
    vcpus: PausedVcpus,
    events: Receiver<VcpuEvent>,
}

impl Guest {
    fn new(codes: &[&[u8]], devices: Devices) -> Self {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_kib(32),
        };
        let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
        let vm = Kvm::open().unwrap().create_vm().unwrap();
        vm.add_memory(&memory).unwrap();
        let vcpus = (0..)
            .zip(codes)
            .map(|(index, code)| {
                let address = CODE + u64::from(index) * 0x1000;
                memory
                    .write_bytes(GuestAddress::new(address), code)
                    .unwrap();
                vcpu(&*vm, index, address)
            })
            .collect();
        let (sender, events) = channel();
        let sender = Mutex::new(sender);
        let listener = move |event| sender.lock().unwrap().send(event).unwrap();
        let vcpus = PausedVcpus::start(vcpus, &Arc::new(devices), listener).unwrap();
        Self {
            memory,
            _vm: vm,
            vcpus,
            events,
        }
    }

    /// Returns the counter of the guest.
    fn count(&self) -> u32 {
        self.memory.read(COUNTER).unwrap()
    }
}

/// Creates a vCPU that starts at an address in real mode.
fn vcpu(vm: &dyn Vm, index: u32, address: u64) -> Box<dyn Vcpu> {
    let vcpu = vm.create_vcpu(index).unwrap();
    let mut system = vcpu.system_registers().unwrap();
    system.cs.base = 0;
    system.cs.selector = 0;
    vcpu.set_system_registers(&system).unwrap();
    let registers = GeneralRegisters {
        rip: address,
        rflags: 2,
        ..Default::default()
    };
    vcpu.set_general_registers(&registers).unwrap();
    vcpu
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_counts_only_while_it_runs() {
    let mut guest = Guest::new(&[COUNT], Devices::default());
    assert_eq!(guest.count(), 0);
    for _ in 0..100 {
        let before = guest.count();
        let running = guest.vcpus.resume().unwrap();
        while guest.memory.read::<u32>(COUNTER).unwrap() == before {}
        guest.vcpus = running.pause().unwrap();
        let paused = guest.count();
        sleep(Duration::from_micros(100));
        assert_eq!(guest.count(), paused);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn an_unusable_vcpu_does_not_run() {
    let guest = Guest::new(&[COUNT], Devices::default());
    let count = || guest.memory.read::<u32>(COUNTER).unwrap();
    let mut running = guest.vcpus.resume_only(|_| false).unwrap();
    for _ in 0..10 {
        let before = count();
        sleep(Duration::from_millis(1));
        assert_eq!(count(), before);
        running.run_only(|_| true).unwrap();
        while count() == before {}
        while running.run_only(|_| false).unwrap() == PauseProgress::Waiting {}
    }
    // A pause also includes the vCPUs that do not run.
    let paused = running.pause().unwrap();
    let before = count();
    let running = paused.resume().unwrap();
    while count() == before {}
    drop(running);
}

#[test]
#[ignore = "needs a lab host"]
fn a_pause_right_after_a_resume_is_not_lost() {
    // The second vCPU waits for a start by the first one, which never happens.
    let mut guest = Guest::new(&[HALT, HALT], Devices::default());
    let started = Instant::now();
    for _ in 0..1000 {
        guest.vcpus = guest.vcpus.resume().unwrap().pause().unwrap();
    }
    let elapsed = started.elapsed();
    println!(
        "a resume and a pause of two vCPUs take {:?}",
        elapsed / 1000
    );
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
}

#[test]
#[ignore = "needs a lab host"]
fn vcpus_end_while_they_run() {
    for code in [COUNT, HALT] {
        let guest = Guest::new(&[code], Devices::default());
        let running = guest.vcpus.resume().unwrap();
        sleep(Duration::from_millis(1));
        drop(running);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_reset_is_reported_and_the_guest_can_still_be_paused() {
    let guest = Guest::new(&[RESET], Devices::default());
    let running = guest.vcpus.resume().unwrap();
    let event = guest.events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(
        event,
        VcpuEvent {
            vcpu_index: 0,
            kind: VcpuEventKind::TripleFault
        }
    ));
    running.pause().unwrap();
}

/// A device that counts its reads.
#[derive(Debug, Default)]
struct ReadCounter(Mutex<u32>);

impl BusDevice for ReadCounter {
    fn read(&self, _offset: u64, data: &mut [u8]) {
        *self.0.lock().unwrap() += 1;
        data.fill(0);
    }

    fn write(&self, _offset: u64, _data: &[u8]) {}
}

#[test]
#[ignore = "needs a lab host"]
fn a_pause_completes_the_current_access() {
    let devices = Devices::default();
    let device = Arc::new(ReadCounter::default());
    let range = BusRange {
        start: 0x42,
        size: 1,
    };
    devices.ports.insert(range, device.clone()).unwrap();
    let mut guest = Guest::new(&[READ_PORT], devices);
    let started = Instant::now();
    for _ in 0..200 {
        let running = guest.vcpus.resume().unwrap();
        sleep(Duration::from_micros(500));
        guest.vcpus = running.pause().unwrap();
        // The guest counts after each read, so the difference is at most one.
        let reads = *device.0.lock().unwrap();
        assert!([0, 1].contains(&(reads - guest.count())));
    }
    let reads = *device.0.lock().unwrap();
    println!("about {:?} for each read", started.elapsed() / reads);
}
