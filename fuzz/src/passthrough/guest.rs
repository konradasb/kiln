//! The parts of a VM that a passed-through device uses, without KVM.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

use kiln_hypervisor::{DeviceMemoryController, HypervisorError, InterruptMessage};
use kiln_interrupts::{InterruptError, LevelInterruptController, LevelSource};
use kiln_memory::DeviceMemory;
use kiln_units::GuestAddress;

use crate::reached::reached;

/// The registers that are mapped into the guest: their sizes by address.
#[derive(Debug, Default)]
pub(super) struct MappedRegisters(Mutex<BTreeMap<u64, u64>>);

impl MappedRegisters {
    /// Checks that the guest has no mapping.
    pub(super) fn expect_none(&self) {
        let mapped = self.0.lock().unwrap();
        assert!(mapped.is_empty(), "{mapped:x?}");
    }
}

impl DeviceMemoryController for MappedRegisters {
    fn add_device_memory(
        &self,
        start: GuestAddress,
        memory: &Arc<DeviceMemory>,
    ) -> Result<(), HypervisorError> {
        let (start, size) = (start.as_u64(), memory.size().as_u64());
        assert_eq!((start % 4096, size % 4096), (0, 0));
        let end = start.checked_add(size).unwrap();
        let mut mapped = self.0.lock().unwrap();
        // KVM refuses overlapping ranges too.
        let previous = mapped.range(..end).next_back();
        if previous.is_some_and(|(other, size)| other + size > start) {
            return Err(HypervisorError::Refused {
                action: "map registers",
                source: io::ErrorKind::AlreadyExists.into(),
            });
        }
        mapped.insert(start, size);
        reached("registers that the guest accesses directly");
        Ok(())
    }

    fn remove_device_memory(&self, start: GuestAddress) -> Result<(), HypervisorError> {
        let removed = self.0.lock().unwrap().remove(&start.as_u64());
        assert!(removed.is_some(), "nothing is mapped at {start}");
        Ok(())
    }
}

/// The interrupt line for the pin of the device.
#[derive(Debug, Default)]
pub(super) struct Line(Mutex<Option<Arc<dyn LevelSource>>>);

impl Line {
    /// Sets the interrupt vector of the line, or masks it.
    pub(super) fn set_message(&self, vector: Option<u8>) {
        if let Some(source) = &*self.0.lock().unwrap() {
            source.set_message(vector.map(|vector| InterruptMessage {
                address: 0xfee0_0000,
                data: vector.into(),
                device_id: 0,
            }));
        }
    }

    /// Reports the end of the interrupt.
    pub(super) fn unmask(&self) {
        if let Some(source) = &*self.0.lock().unwrap() {
            source.unmask();
        }
    }
}

impl LevelInterruptController for Line {
    fn add_source(&self, _line: u32, source: &Arc<dyn LevelSource>) -> Result<(), InterruptError> {
        *self.0.lock().unwrap() = Some(Arc::clone(source));
        Ok(())
    }

    fn end_interrupt(&self, _vector: u8) {
        self.unmask();
    }
}
