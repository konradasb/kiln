//! A device with an arbitrary configuration space, which checks what Kiln does with it.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex};

use arbitrary::{Arbitrary, Unstructured};
use kiln_event::Event;
use kiln_memory::DeviceMemory;
use kiln_passthrough::{HostFunction, InterruptKind, RegisterArea, Registers};
use rustix::fs::{MemfdFlags, memfd_create};

use super::guest::MappedRegisters;
use super::map;
use crate::reached::reached;

/// The part of each BAR with a content. The guest can also access the rest, but the device does not
/// respond there.
const CONTENT_SIZE: u64 = 1 << 20;

/// The registers of the configuration space that Kiln provides: the BARs and the expansion ROM.
const OWN_REGISTERS: [Range<u64>; 2] = [0x10..0x28, 0x30..0x34];

/// The offset of the command register.
const COMMAND: u64 = 4;

/// The command bit that enables the BARs.
const COMMAND_MEMORY: u8 = 1 << 1;

/// The offsets of the capabilities.
const CAPABILITIES: Range<u8> = 0x40..0xf0;

/// The distance between two capabilities.
const CAPABILITY_SIZE: u8 = 0x10;

/// Returns the offset of the control register of a capability, which may not exist.
pub(super) fn control_register(index: u8) -> u64 {
    let count = CAPABILITIES.len() / usize::from(CAPABILITY_SIZE);
    let count = u8::try_from(count).unwrap();
    u64::from(CAPABILITIES.start + index % count * CAPABILITY_SIZE) + 2
}

/// The description of a device.
#[derive(Arbitrary, Debug)]
pub(super) struct Description {
    /// Whether the configuration space has 4096 bytes instead of 256.
    is_express: bool,
    /// The BARs.
    bars: [Bar; 6],
    /// The capabilities, which follow each other in the configuration space.
    capabilities: Vec<Capability>,
    /// The headers of the extended capabilities.
    extended_capabilities: Vec<(u16, u8)>,
    /// Bytes that differ from a valid configuration space.
    edits: Vec<(u16, u8)>,
}

/// A BAR.
#[derive(Clone, Copy, Debug)]
struct Bar {
    /// The type bits.
    kind: u8,
    /// The size, as a power of two. A BAR without a size does not exist.
    size: Option<u8>,
    /// The pages that a guest can access directly.
    mappable: [(u8, u8); 2],
}

impl Arbitrary<'_> for Bar {
    /// Creates a usable BAR in most cases. Kiln refuses a device if a single BAR does not fit.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(Self {
            kind: input.arbitrary::<u8>()? & if input.ratio(1, 8)? { 0b1111 } else { 0b1100 },
            size: match input.int_in_range(0..=15)? {
                0..=4 => None,
                5..=14 => Some(input.int_in_range(12..=21)?),
                _ => Some(input.arbitrary()?),
            },
            mappable: input.arbitrary()?,
        })
    }
}

/// A capability.
#[derive(Clone, Copy, Debug)]
enum Capability {
    /// MSI-X.
    Msix {
        /// The control register.
        control: u16,
        /// The BAR and the offset of the table.
        table: (u8, u16),
        /// The BAR and the offset of the pending bits.
        pending: (u8, u16),
    },
    /// MSI.
    Msi {
        /// The control register.
        control: u16,
    },
    /// Any capability.
    Any {
        /// The ID.
        id: u8,
        /// The content.
        content: [u8; 6],
    },
}

impl Arbitrary<'_> for Capability {
    /// Creates tables of MSI-X that are in a BAR in most cases. Kiln hides the capability
    /// otherwise.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(match input.int_in_range(0..=7)? {
            0..=2 => Self::Msix {
                control: input.int_in_range(0..=63)?,
                table: (input.int_in_range(0..=5)?, input.arbitrary()?),
                pending: (input.int_in_range(0..=5)?, input.arbitrary()?),
            },
            3 => Self::Msix {
                control: input.arbitrary()?,
                table: input.arbitrary()?,
                pending: input.arbitrary()?,
            },
            4..=6 => Self::Msi {
                control: input.arbitrary()?,
            },
            _ => Self::Any {
                id: input.arbitrary()?,
                content: input.arbitrary()?,
            },
        })
    }
}

/// A device.
#[derive(Debug)]
pub(super) struct Hardware {
    /// The configuration space after a reset.
    original: Vec<u8>,
    /// The configuration space.
    space: Mutex<Vec<u8>>,
    /// The BARs.
    bars: Vec<RegisterArea>,
    /// The content of the BARs.
    content: Vec<File>,
    /// The enabled interrupts.
    events: Mutex<Option<(InterruptKind, Vec<Arc<Event>>)>>,
    /// The mappings of the guest.
    mapped: Arc<MappedRegisters>,
}

impl Hardware {
    /// Returns a device.
    pub(super) fn new(description: &Description, mapped: &Arc<MappedRegisters>) -> Self {
        let space = description.space();
        let content = description.bars.iter().map(|_| {
            let file = File::from(memfd_create("bar", MemfdFlags::empty()).unwrap());
            file.set_len(CONTENT_SIZE).unwrap();
            file
        });
        Self {
            original: space.clone(),
            space: Mutex::new(space),
            content: content.collect(),
            bars: description.bars.into_iter().map(Bar::area).collect(),
            events: Mutex::default(),
            mapped: Arc::clone(mapped),
        }
    }

    /// Signals an interrupt, if it is enabled.
    pub(super) fn signal(&self, vector: usize) {
        if let Some((_, events)) = &*self.events.lock().unwrap() {
            events[vector % events.len()].signal();
        }
    }
}

impl Description {
    /// Returns the configuration space.
    fn space(&self) -> Vec<u8> {
        let mut space = vec![0; if self.is_express { 0x1000 } else { 0x100 }];
        let mut set = |offset: usize, bytes: &[u8]| {
            if let Some(room) = space.get_mut(offset..offset + bytes.len()) {
                room.copy_from_slice(bytes);
            }
        };
        set(0, &[0xec, 0x10, 0x25, 0x81]);
        for (index, bar) in self.bars.iter().enumerate() {
            set(0x10 + index * 4, &[bar.kind & 0b1111]);
        }
        set(0x3d, &[1]);
        let mut link = 0x34;
        let offsets = CAPABILITIES.step_by(CAPABILITY_SIZE.into());
        for (offset, capability) in offsets.zip(&self.capabilities) {
            set(link, &[offset]);
            link = usize::from(offset) + 1;
            set(usize::from(offset), &capability.bytes());
        }
        let count = self.extended_capabilities.len().min(0xf00 / 0x40);
        for (index, (id, version)) in self.extended_capabilities.iter().take(count).enumerate() {
            let offset = 0x100 + index * 0x40;
            let next = if index + 1 < count { offset + 0x40 } else { 0 };
            let next = u32::try_from(next).unwrap() << 20;
            let header = u32::from(*id) | u32::from(version & 0xf) << 16 | next;
            set(offset, &header.to_le_bytes());
        }
        for (offset, value) in &self.edits {
            set(usize::from(offset % 0x1000), &[*value]);
        }
        space
    }
}

impl Bar {
    /// Returns the registers of the BAR.
    fn area(self) -> RegisterArea {
        let size = self.size.map_or(0, |size| 1_u64 << (size % 48));
        let pages = size.min(CONTENT_SIZE) / 4096;
        let mut mappable = Vec::new();
        let mut first = 0;
        for (gap, length) in self.mappable {
            let start = first + u64::from(gap);
            let end = (start + u64::from(length)).min(pages);
            if start < end {
                mappable.push(start * 4096..end * 4096);
                first = end;
            }
        }
        RegisterArea { size, mappable }
    }
}

impl Capability {
    /// Returns the capability without a link.
    fn bytes(self) -> Vec<u8> {
        let place = |(bar, offset): (u8, u16)| u32::from(offset & !0b111) | u32::from(bar & 0b111);
        match self {
            Self::Msix {
                control,
                table,
                pending,
            } => {
                let mut bytes = vec![0x11, 0];
                bytes.extend(control.to_le_bytes());
                bytes.extend(place(table).to_le_bytes());
                bytes.extend(place(pending).to_le_bytes());
                bytes
            }
            Self::Msi { control } => {
                let mut bytes = vec![0x05, 0];
                bytes.extend(control.to_le_bytes());
                bytes
            }
            Self::Any { id, content } => {
                let mut bytes = vec![id, 0];
                bytes.extend(content);
                bytes
            }
        }
    }
}

impl HostFunction for Hardware {
    fn area(&self, registers: Registers) -> io::Result<RegisterArea> {
        Ok(match registers {
            Registers::Bar(bar) => self.bars[bar].clone(),
            Registers::Configuration => RegisterArea {
                size: self.original.len().try_into().unwrap(),
                mappable: Vec::new(),
            },
        })
    }

    fn read(&self, registers: Registers, offset: u64, data: &mut [u8]) -> io::Result<()> {
        match registers {
            Registers::Bar(bar) => {
                reached("an access to a register through Kiln");
                self.content[bar].read_exact_at(data, offset)
            }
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
        let end = offset + u64::try_from(data.len()).unwrap();
        match registers {
            Registers::Bar(bar) if end <= CONTENT_SIZE => {
                self.content[bar].write_all_at(data, offset)
            }
            Registers::Bar(_) => Err(io::ErrorKind::InvalidInput.into()),
            Registers::Configuration => {
                for own in OWN_REGISTERS {
                    assert!(
                        end <= own.start || own.end <= offset,
                        "{offset:#x} {data:x?}"
                    );
                }
                if let Some(index) = COMMAND.checked_sub(offset)
                    && let Some(command) = data.get(usize::try_from(index).unwrap())
                    && command & COMMAND_MEMORY == 0
                {
                    // An access through a mapping would end the VM from now on.
                    self.mapped.expect_none();
                }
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
        assert!(
            !range.is_empty()
                && [range.start, range.end]
                    .iter()
                    .all(|bound| bound.is_multiple_of(4096))
        );
        map(&self.content[bar], range)
    }

    fn set_interrupts(&self, kind: InterruptKind, events: &[Arc<Event>]) -> io::Result<()> {
        let mut enabled = self.events.lock().unwrap();
        if let Some((other, _)) = &*enabled {
            assert_eq!(*other, kind, "VFIO enables only one type at a time");
        }
        *enabled = (!events.is_empty()).then(|| (kind, events.to_vec()));
        if enabled.is_some() {
            reached(match kind {
                InterruptKind::Msix => "enabled MSI-X interrupts",
                InterruptKind::Msi => "an enabled MSI interrupt",
                InterruptKind::Pin => "an enabled interrupt over the pin",
            });
        }
        Ok(())
    }

    fn unmask_pin(&self) -> io::Result<()> {
        Ok(())
    }

    fn reset(&self) -> io::Result<()> {
        // The reset disables the BARs.
        self.mapped.expect_none();
        self.space.lock().unwrap().clone_from(&self.original);
        Ok(())
    }
}
