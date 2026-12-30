//! Creates, saves and runs a VM on aarch64 in confined threads. A missing rule kills this test
//! program with `SIGSYS`. On x86-64, the tests of `kiln-vmm` cover the same rules.
#![cfg(all(target_os = "linux", target_arch = "aarch64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::thread;

use kiln_confinement::{Confinement, ThreadKind};
use kiln_hypervisor::{
    DeviceAccess, GicAddresses, Hypervisor, RegisterId, Vcpu, VcpuStart, VcpuStop,
};
use kiln_kvm::Kvm;
use kiln_memory::{Backing, GuestMemory, aarch64_layout};
use kiln_units::{ByteSize, GuestAddress};

/// The addresses of the interrupt controller.
const GIC: GicAddresses = GicAddresses {
    distributor: GuestAddress::new(0x800_0000),
    redistributors: GuestAddress::new(0x80a_0000),
    message_controller: GuestAddress::new(0x808_0000),
};

/// Guest code that calls the PSCI function `SYSTEM_OFF`.
const POWER_OFF: [u32; 3] = [
    0xd2b0_8000, // mov x0, 0x84000000
    0xf280_0100, // movk x0, 0x8
    0xd400_0002, // hvc 0
];

/// A machine without devices.
struct NoDevices;

impl DeviceAccess for NoDevices {
    fn read_port(&self, _port: u16, _data: &mut [u8]) {}
    fn write_port(&self, _port: u16, _data: &[u8]) {}
    fn read_memory(&self, _address: GuestAddress, _data: &mut [u8]) {}
    fn write_memory(&self, _address: GuestAddress, _data: &[u8]) {}
    fn end_interrupt(&self, _vector: u8) {}
}

/// Creates a VM with one vCPU, as a forked process does.
fn create_vcpu(kvm: &Kvm, memory: &GuestMemory) -> Box<dyn Vcpu> {
    let vm = kvm.create_vm().unwrap();
    vm.add_memory(memory).unwrap();
    vm.written_page_recorder()
        .unwrap()
        .track_written_pages()
        .unwrap();
    let vcpu = vm.create_vcpu(0).unwrap();
    vcpu.initialise(VcpuStart::Running).unwrap();
    vm.start_interrupt_controller(&GIC).unwrap();

    // The state of a new vCPU replaces itself.
    let now = vm.clock().unwrap();
    let state = vcpu.state().unwrap();
    let clock = vcpu.clock(&now).unwrap();
    vcpu.set_state(&state).unwrap();
    vcpu.set_clock(&clock, &now).unwrap();
    // A snapshot saves the interrupt controller, a restore sets it, and a reboot resets it.
    let interrupts = vm
        .savable_interrupt_controller()
        .unwrap()
        .save_interrupt_controller()
        .unwrap();
    vm.savable_interrupt_controller()
        .unwrap()
        .restore_interrupt_controller(&interrupts)
        .unwrap();
    vm.reset_interrupt_controller().unwrap();
    vm.written_page_recorder()
        .unwrap()
        .take_written_pages()
        .unwrap();
    vcpu
}

#[test]
#[ignore = "needs a lab host"]
fn confined_threads_create_and_run_a_vm() {
    let layout = aarch64_layout(ByteSize::from_mib(2));
    let start = layout[0].start;
    let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
    memory
        .write_bytes(start, &POWER_OFF.map(u32::to_le_bytes).concat())
        .unwrap();
    let kvm = Kvm::open().unwrap();

    let [control, vcpu_thread] =
        [ThreadKind::ForkingControl, ThreadKind::Vcpu].map(|kind| Confinement::new(kind).unwrap());
    let control = thread::spawn(move || {
        control.apply().unwrap();
        create_vcpu(&kvm, &memory)
    });
    let mut vcpu = control.join().unwrap();
    let vcpu_thread = thread::spawn(move || {
        vcpu.attach_to_thread().unwrap();
        vcpu_thread.apply().unwrap();
        // A reboot sets the initial state again. Only the thread that creates a vCPU initialises
        // it, because this also selects the vector lengths of SVE, which is possible only once.
        let state = vcpu.state().unwrap();
        vcpu.set_state(&state).unwrap();
        vcpu.set_register(RegisterId::PROGRAM_COUNTER, start.as_u64())
            .unwrap();
        vcpu.run(&NoDevices).unwrap()
    });
    let stop = vcpu_thread.join().unwrap();
    assert!(matches!(stop, VcpuStop::PowerOff), "{stop:?}");
}
