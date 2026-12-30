//! A minimal guest, and the pieces of code that the tests share.

use std::sync::{Arc, Mutex};

use kiln_hypervisor::{
    DeviceAccess, GicAddresses, Hypervisor, RegisterId, Vcpu, VcpuStart, VcpuStop, Vm,
};
use kiln_kvm::Kvm;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

/// The start of RAM, which contains the code of the first vCPU.
pub(crate) const RAM: u64 = 0x4000_0000;

/// An address outside RAM.
pub(crate) const DEVICE: u64 = 0x1000_0000;

/// The distributor of the interrupt controller.
pub(crate) const DISTRIBUTOR: u64 = 0x0800_0000;
/// The redistributor of the first vCPU.
pub(crate) const REDISTRIBUTOR: u64 = 0x080a_0000;
/// The interrupt translation service.
pub(crate) const TRANSLATION_SERVICE: u64 = 0x0810_0000;

/// The addresses of the interrupt controller.
pub(crate) const ADDRESSES: GicAddresses = GicAddresses {
    distributor: GuestAddress::new(DISTRIBUTOR),
    redistributors: GuestAddress::new(REDISTRIBUTOR),
    message_controller: GuestAddress::new(TRANSLATION_SERVICE),
};

/// Ends the guest with the PSCI call `SYSTEM_OFF`.
pub(crate) const POWER_OFF: &[u32] = &[
    0xd2b0_8000, // mov x0, 0x84000000
    0xf280_0100, // movk x0, 0x8
    0xd400_0002, // hvc 0
];

/// Writes the virtual counter to the device.
pub(crate) const REPORT_COUNTER: &[u32] = &[
    0xd2a2_0009, // mov x9, DEVICE
    0xd503_3fdf, // isb
    0xd53b_e040, // mrs x0, cntvct_el0
    0xf900_0120, // str x0, [x9]
];

/// A device access of a guest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Access {
    /// A read of this number of bytes.
    Read(u64, usize),
    /// A write of these bytes.
    Write(u64, Vec<u8>),
}

/// Returns a write of 64 bits.
pub(crate) fn write(address: u64, value: u64) -> Access {
    Access::Write(address, value.to_le_bytes().to_vec())
}

/// Devices that record each access, and return 0x5a for reads.
#[derive(Default)]
pub(crate) struct Recorder(Mutex<Vec<Access>>);

impl DeviceAccess for Recorder {
    fn read_port(&self, _port: u16, _data: &mut [u8]) {
        unreachable!("aarch64 has no ports");
    }

    fn write_port(&self, _port: u16, _data: &[u8]) {
        unreachable!("aarch64 has no ports");
    }

    fn read_memory(&self, address: GuestAddress, data: &mut [u8]) {
        let access = Access::Read(address.as_u64(), data.len());
        self.0.lock().unwrap().push(access);
        data.fill(0x5a);
    }

    fn write_memory(&self, address: GuestAddress, data: &[u8]) {
        let access = Access::Write(address.as_u64(), data.to_vec());
        self.0.lock().unwrap().push(access);
    }

    fn end_interrupt(&self, _vector: u8) {}
}

impl Recorder {
    /// Returns the accesses.
    pub(crate) fn into_accesses(self) -> Vec<Access> {
        self.0.into_inner().unwrap()
    }
}

/// A VM with 1 MiB of RAM, and one vCPU at the start of the code.
pub(crate) struct Guest {
    pub(crate) memory: GuestMemory,
    pub(crate) vm: Arc<dyn Vm>,
    pub(crate) vcpu: Box<dyn Vcpu>,
}

impl Guest {
    /// Creates a guest that is ready to run.
    pub(crate) fn new(code: &[&[u32]]) -> Self {
        let guest = Self::without_interrupt_controller(code);
        guest.start_interrupt_controller();
        guest
    }

    /// Creates a guest that can have more vCPUs. It can run after the start of the interrupt
    /// controller.
    pub(crate) fn without_interrupt_controller(code: &[&[u32]]) -> Self {
        let ram = RamRange {
            start: GuestAddress::new(RAM),
            size: ByteSize::from_mib(1),
        };
        let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
        Self::with_memory(memory, code)
    }

    /// Creates a guest with memory that already has contents, but without an interrupt controller.
    pub(crate) fn with_memory(memory: GuestMemory, code: &[&[u32]]) -> Self {
        let vm: Arc<dyn Vm> = Kvm::open().unwrap().create_vm().unwrap().into();
        vm.add_memory(&memory).unwrap();
        let vcpu = vm.create_vcpu(0).unwrap();
        vcpu.initialise(VcpuStart::Running).unwrap();
        vcpu.set_register(RegisterId::PROGRAM_COUNTER, RAM).unwrap();
        let guest = Self { memory, vm, vcpu };
        guest.load(RAM, code);
        guest
    }

    /// Starts the interrupt controller.
    pub(crate) fn start_interrupt_controller(&self) {
        self.vm.start_interrupt_controller(&ADDRESSES).unwrap();
    }

    /// Writes code to the guest memory.
    pub(crate) fn load(&self, address: u64, code: &[&[u32]]) {
        let code = code.concat();
        let bytes: Vec<_> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
        let address = GuestAddress::new(address);
        self.memory.write_bytes(address, &bytes).unwrap();
    }

    /// Writes 64 bits to the guest memory.
    pub(crate) fn store(&self, address: u64, value: u64) {
        self.memory
            .write(GuestAddress::new(address), &value)
            .unwrap();
    }

    /// Runs the vCPU until the guest powers off, and returns the accesses of the guest.
    pub(crate) fn run(&mut self) -> Vec<Access> {
        let devices = Recorder::default();
        assert_eq!(self.vcpu.run(&devices).unwrap(), VcpuStop::PowerOff);
        devices.into_accesses()
    }
}
