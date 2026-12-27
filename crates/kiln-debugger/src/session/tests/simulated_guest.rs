//! A guest with simulated registers and memory.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::convert::Infallible;

use kiln_units::GuestAddress;

use crate::{Architecture, Guest, GuestError, HardwareSlots, Registers};

/// The virtual address of the kernel.
pub(super) const KERNEL: u64 = 0xffff_ffff_8000_0000;

/// The size of the memory. The page tables are in its first 16 KiB.
const MEMORY_SIZE: usize = 0x10_0000;

/// A guest with two vCPUs. The kernel is mapped at [`KERNEL`], which is the physical address 0.
pub(super) struct SimulatedGuest {
    architecture: Architecture,
    pub(super) registers: BTreeMap<usize, Registers>,
    memory: RefCell<Vec<u8>>,
}

impl SimulatedGuest {
    /// An x86-64 guest that has enabled paging.
    pub(super) fn x86_64() -> Self {
        let guest = Self::new(Architecture::X86_64, |name| match name {
            "cr0" => 1 << 31 | 1,
            "efer" => 1 << 10,
            "cr3" => 0x1000,
            "cs" => 0x10,
            "rip" => KERNEL + 0x8000,
            _ => 0,
        });
        guest.write_u64(0x1000 + 511 * 8, 0x2063);
        guest.write_u64(0x2000 + 510 * 8, 0x3063);
        // A page of 2 MiB at the physical address 0.
        guest.write_u64(0x3000, 0x1e3);
        guest
    }

    /// An aarch64 guest without paging.
    pub(super) fn aarch64() -> Self {
        Self::new(Architecture::Aarch64, |name| match name {
            "pc" => 0x8000,
            "cpsr" => 0x5,
            "VBAR_EL1" => 0x4000,
            _ => 0,
        })
    }

    fn new(architecture: Architecture, value: impl Fn(&str) -> u64) -> Self {
        let read = |name| Ok::<_, Infallible>(Some(value(name).into()));
        let registers = Registers::read(architecture, read).unwrap();
        Self {
            architecture,
            registers: BTreeMap::from([(0, registers.clone()), (1, registers)]),
            memory: RefCell::new(vec![0; MEMORY_SIZE]),
        }
    }

    pub(super) fn write_u64(&self, address: u64, value: u64) {
        let address = GuestAddress::new(address);
        self.write_memory(address, &value.to_le_bytes()).unwrap();
    }

    /// Returns bytes at a physical address.
    pub(super) fn bytes<const N: usize>(&self, address: u64) -> [u8; N] {
        let mut bytes = [0; N];
        self.read_memory(GuestAddress::new(address), &mut bytes)
            .unwrap();
        bytes
    }

    pub(super) fn set(&mut self, vcpu: usize, name: &str, value: u64) {
        self.registers
            .get_mut(&vcpu)
            .unwrap()
            .set_value(name, value);
    }

    pub(super) fn value(&self, vcpu: usize, name: &str) -> u64 {
        self.registers[&vcpu].value(name)
    }
}

impl Guest for SimulatedGuest {
    fn architecture(&self) -> Architecture {
        self.architecture
    }

    fn vcpus(&self) -> Vec<usize> {
        self.registers.keys().copied().collect()
    }

    fn registers(&mut self, vcpu: usize) -> Result<Registers, GuestError> {
        self.registers
            .get(&vcpu)
            .cloned()
            .ok_or(GuestError::Refused)
    }

    fn set_registers(&mut self, vcpu: usize, registers: &Registers) -> Result<(), GuestError> {
        // Like KVM, the simulation rejects invalid control registers.
        if registers.value("cr0") >> 32 != 0 {
            return Err(GuestError::Refused);
        }
        self.registers.insert(vcpu, registers.clone());
        Ok(())
    }

    fn read_memory(&self, address: GuestAddress, bytes: &mut [u8]) -> Result<(), GuestError> {
        let start = usize::try_from(address.as_u64()).unwrap();
        let end = start.checked_add(bytes.len()).ok_or(GuestError::NoMemory)?;
        let memory = self.memory.borrow();
        bytes.copy_from_slice(memory.get(start..end).ok_or(GuestError::NoMemory)?);
        Ok(())
    }

    fn write_memory(&self, address: GuestAddress, bytes: &[u8]) -> Result<(), GuestError> {
        let start = usize::try_from(address.as_u64()).unwrap();
        let end = start.checked_add(bytes.len()).ok_or(GuestError::NoMemory)?;
        let mut memory = self.memory.borrow_mut();
        let memory = memory.get_mut(start..end).ok_or(GuestError::NoMemory)?;
        memory.copy_from_slice(bytes);
        Ok(())
    }

    fn hardware_slots(&mut self) -> HardwareSlots {
        match self.architecture {
            Architecture::X86_64 => HardwareSlots::Shared(4),
            Architecture::Aarch64 => HardwareSlots::Separate {
                breakpoints: 6,
                watchpoints: 4,
            },
        }
    }
}
