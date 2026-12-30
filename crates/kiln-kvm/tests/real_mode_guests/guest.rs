//! A minimal guest, and devices that record its accesses.

use std::sync::{Arc, Mutex};

use kiln_hypervisor::{DeviceAccess, GeneralRegisters, Hypervisor, Vcpu, VcpuStop, Vm};
use kiln_kvm::Kvm;
use kiln_memory::{Backing, GuestMemory, PluggableRange, RamRange};
use kiln_units::{ByteSize, GuestAddress};

/// The address of the guest code.
pub(crate) const CODE: GuestAddress = GuestAddress::new(0x1000);

/// An address outside RAM that the code can access.
pub(crate) const DEVICE: u16 = 0x8000;

/// `lidt [0x2000]`, `int3`. The memory at this address contains zeros, so the length of the table
/// is 0.
pub(crate) const END: &[u8] = &[0x0f, 0x01, 0x1e, 0x00, 0x20, 0xcc];

/// A device access of a guest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Access {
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
pub(crate) struct Recorder(pub(crate) Mutex<Vec<Access>>);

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
pub(crate) const MORE_RAM: PluggableRange = PluggableRange {
    range: RamRange {
        start: GuestAddress::new(0x1_0000),
        size: ByteSize::from_kib(8),
    },
    block_size: ByteSize::from_kib(4),
};

/// A VM with 32 KiB of RAM, and one vCPU at the start of the code.
pub(crate) struct Guest {
    pub(crate) memory: GuestMemory,
    pub(crate) vm: Arc<dyn Vm>,
    pub(crate) vcpu: Box<dyn Vcpu>,
}

impl Guest {
    pub(crate) fn new(code: &[&[u8]]) -> Self {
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
    pub(crate) fn run(&mut self) -> Vec<Access> {
        let devices = Recorder::default();
        assert_eq!(self.vcpu.run(&devices).unwrap(), VcpuStop::TripleFault);
        devices.0.into_inner().unwrap()
    }
}
