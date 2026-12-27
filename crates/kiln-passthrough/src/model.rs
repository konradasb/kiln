//! A model of a function of the host, for tests.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::fd::AsFd;
use std::sync::{Arc, Mutex};

use kiln_memory::DeviceMemory;
use kiln_units::ByteSize;
use rustix::fs::{MemfdFlags, memfd_create};
use vmm_sys_util::eventfd::EventFd;

use crate::host_function::{HostFunction, InterruptKind, RegisterArea, Registers};

/// A function with a configuration space and BARs that contain plain memory.
#[derive(Debug)]
pub(crate) struct Model {
    /// The configuration space.
    pub(crate) space: Mutex<Vec<u8>>,
    /// The BARs.
    bars: Vec<RegisterArea>,
    /// The content of all BARs, one after the other.
    content: File,
    /// The enabled interrupts.
    pub(crate) events: Mutex<Option<(InterruptKind, Vec<Arc<EventFd>>)>>,
    /// The number of times that the pin was unmasked.
    pub(crate) unmasked: Mutex<u32>,
    /// The number of resets.
    pub(crate) resets: Mutex<u32>,
}

/// The distance between the BARs in the file of the model.
const BAR_DISTANCE: u64 = 1 << 20;

impl Model {
    /// Returns the RTL8125 network card, with the capabilities of the real one: power management,
    /// MSI, PCI Express, MSI-X with 32 vectors in BAR 4, and vital product data. The extended ones
    /// are error reporting, virtual channels and a serial number.
    pub(crate) fn network_card() -> Self {
        let mut space = vec![0; 4096];
        let mut set = |offset: usize, bytes: &[u8]| {
            space[offset..offset + bytes.len()].copy_from_slice(bytes);
        };
        set(0x00, &[0xec, 0x10, 0x25, 0x81, 0x00, 0x04, 0x10, 0x00]);
        set(0x08, &[0x05, 0x00, 0x00, 0x02, 0x10, 0x00, 0x80, 0x00]);
        set(0x10, &[0x01, 0xe0, 0, 0, 0, 0, 0, 0]);
        set(0x18, &[0x04, 0x00, 0x31, 0xa1, 0, 0, 0, 0]);
        set(0x20, &[0x04, 0x00, 0x32, 0xa1, 0, 0, 0, 0]);
        set(0x30, &[0x00, 0x00, 0x30, 0xa1, 0x40]);
        set(0x3c, &[0xff, 0x01]);
        set(0x40, &[0x01, 0x50, 0xc3, 0xff, 0x08]);
        set(0x50, &[0x05, 0x70, 0x80, 0x01]);
        set(0x70, &[0x10, 0xb0, 0x02, 0x02]);
        set(0xb0, &[0x11, 0xd0, 0x1f, 0x00, 4, 0, 0, 0, 4, 8, 0, 0]);
        set(0xd0, &[0x03, 0x00]);
        set(0x100, &0x1482_0001_u32.to_le_bytes());
        set(0x148, &0x1681_0002_u32.to_le_bytes());
        set(0x168, &0x0001_0003_u32.to_le_bytes());
        let trapped = |size| RegisterArea {
            size,
            mappable: Vec::new(),
        };
        let mappable = |size| RegisterArea {
            size,
            mappable: std::iter::once(0..size).collect(),
        };
        Self::new(
            space,
            vec![
                trapped(0x100),
                trapped(0),
                mappable(0x1_0000),
                trapped(0),
                mappable(0x4000),
                trapped(0),
            ],
        )
    }

    /// Returns a function with this configuration space and these BARs.
    pub(crate) fn new(space: Vec<u8>, bars: Vec<RegisterArea>) -> Self {
        let content = File::from(memfd_create("bars", MemfdFlags::empty()).unwrap());
        content.set_len(BAR_DISTANCE * 6).unwrap();
        Self {
            space: Mutex::new(space),
            bars,
            content,
            events: Mutex::default(),
            unmasked: Mutex::default(),
            resets: Mutex::default(),
        }
    }

    /// Returns the number of enabled interrupts.
    pub(crate) fn enabled_interrupts(&self) -> usize {
        let events = self.events.lock().unwrap();
        events.as_ref().map_or(0, |(_, events)| events.len())
    }

    /// Returns a 32-bit register of the configuration space.
    pub(crate) fn register(&self, offset: usize) -> u32 {
        let space = self.space.lock().unwrap();
        u32::from_le_bytes(*space[offset..].first_chunk().unwrap())
    }
}

/// Returns the position of a BAR access in the file.
fn position(bar: usize, offset: u64) -> u64 {
    u64::try_from(bar).unwrap() * BAR_DISTANCE + offset
}

impl HostFunction for Model {
    fn area(&self, registers: Registers) -> io::Result<RegisterArea> {
        Ok(match registers {
            Registers::Bar(bar) => self.bars[bar].clone(),
            Registers::Configuration => RegisterArea {
                size: self.space.lock().unwrap().len().try_into().unwrap(),
                mappable: Vec::new(),
            },
        })
    }

    fn read(&self, registers: Registers, offset: u64, data: &mut [u8]) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        match registers {
            Registers::Bar(bar) => self.content.read_exact_at(data, position(bar, offset)),
            Registers::Configuration => {
                let space = self.space.lock().unwrap();
                let start = usize::try_from(offset).unwrap();
                let bytes = space.get(start..start + data.len());
                data.copy_from_slice(bytes.ok_or(io::ErrorKind::InvalidInput)?);
                Ok(())
            }
        }
    }

    fn write(&self, registers: Registers, offset: u64, data: &[u8]) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        match registers {
            Registers::Bar(bar) => self.content.write_all_at(data, position(bar, offset)),
            Registers::Configuration => {
                let mut space = self.space.lock().unwrap();
                let start = usize::try_from(offset).unwrap();
                let bytes = space.get_mut(start..start + data.len());
                bytes
                    .ok_or(io::ErrorKind::InvalidInput)?
                    .copy_from_slice(data);
                Ok(())
            }
        }
    }

    fn map(&self, bar: usize, range: &Range<u64>) -> io::Result<DeviceMemory> {
        let size = ByteSize::from_bytes(range.end - range.start);
        DeviceMemory::map(self.content.as_fd(), position(bar, range.start), size)
    }

    fn set_interrupts(&self, kind: InterruptKind, events: &[Arc<EventFd>]) -> io::Result<()> {
        *self.events.lock().unwrap() = (!events.is_empty()).then(|| (kind, events.to_vec()));
        Ok(())
    }

    fn unmask_pin(&self) -> io::Result<()> {
        *self.unmasked.lock().unwrap() += 1;
        Ok(())
    }

    fn reset(&self) -> io::Result<()> {
        *self.resets.lock().unwrap() += 1;
        Ok(())
    }
}
