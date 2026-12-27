//! The boot images and the boot parameters of an x86-64 guest.

use arbitrary::Arbitrary;
use kiln_boot::{BootError, BootPlan, FirmwareTables, PreparedGuest, Processors, ResetRegister};
use kiln_memory::{GuestMemory, RamRange, x86_64_layout};
use kiln_units::{ByteSize, GuestAddress};

use super::Number;

/// The boot parameters that do not depend on the images.
#[derive(Arbitrary, Debug)]
pub(super) struct Parameters {
    /// The address of the ACPI tables.
    acpi_root: Option<u64>,
    /// The numbers of vCPUs and I/O APIC pins for an MP table, if the guest gets one.
    processors: Option<(u32, u8)>,
    /// The port and the value for the code at the reset vector, if the guest gets one.
    reset: Option<(u16, u8)>,
}

impl Parameters {
    /// Writes the parameters to guest memory.
    pub(super) fn write<'file>(
        &self,
        plan: BootPlan<'file>,
        memory: &GuestMemory,
    ) -> Result<PreparedGuest<'file>, BootError> {
        let tables = FirmwareTables {
            acpi_root: self.acpi_root.map(GuestAddress::new),
            processors: self.processors.map(|(count, io_apic_pins)| Processors {
                count,
                io_apic: 0xfec0_0000,
                io_apic_pins,
            }),
            reset: self
                .reset
                .map(|(port, value)| ResetRegister { port, value }),
        };
        plan.write(memory, &tables)
    }
}

/// Returns the memory layout of a guest.
pub(super) fn layout(size: ByteSize) -> Vec<RamRange> {
    x86_64_layout(size)
}

/// A kernel image. The fuzzer does not have to discover the magic numbers of the formats.
#[derive(Arbitrary, Debug)]
pub(super) enum Kernel<'data> {
    /// Arbitrary bytes.
    Any(&'data [u8]),
    /// An x86-64 ELF file.
    Elf(Elf<'data>),
    /// A bzImage.
    BzImage {
        /// The version of the boot protocol.
        version: u16,
        /// The load flags.
        load_flags: u16,
        /// The header from the field `setup_sects` on.
        header: &'data [u8],
    },
}

/// A valid or almost valid ELF file.
#[derive(Arbitrary, Debug)]
pub(super) struct Elf<'data> {
    /// The entry point.
    entry: Number,
    /// The offset of the program headers, if they do not follow the ELF header.
    segments_position: Option<Number>,
    /// The size of a program header, if it is invalid.
    segment_size: Option<u16>,
    /// The program headers.
    segments: Vec<Segment>,
    /// The entry point in a PVH note.
    note: Option<u32>,
    /// The addresses and sizes of sections without file content.
    unwritten: Vec<(Number, Number)>,
    /// The bytes after the segments and the note.
    data: &'data [u8],
    /// Whether these bytes are repeated, so that a segment spans several huge pages.
    is_large: bool,
}

/// A program header of an ELF file.
#[derive(Arbitrary, Debug)]
struct Segment {
    /// The type: 1 is `PT_LOAD`, and 4 is `PT_NOTE`.
    kind: u8,
    /// The file offset, if the content does not follow the program headers.
    position: Option<Number>,
    /// The physical address.
    address: Number,
    /// The size in the file, if it is not that of the remaining content.
    file_size: Option<Number>,
    /// The size in memory.
    memory_size: Number,
}

impl Elf<'_> {
    /// Returns the content of the file.
    fn content(&self) -> Vec<u8> {
        const HEADER_SIZE: u64 = 64;
        const SEGMENT_SIZE: u16 = 56;
        let count = u16::try_from(self.segments.len()).unwrap();
        let data_position = HEADER_SIZE + u64::from(count) * u64::from(SEGMENT_SIZE);
        let mut data = Vec::new();
        if let Some(entry) = self.note {
            for number in [4, 4, 18] {
                data.extend(u32::to_le_bytes(number));
            }
            data.extend(b"Xen\0");
            data.extend(entry.to_le_bytes());
        }
        data.extend(self.data);
        if self.is_large && !self.data.is_empty() {
            const LARGE: usize = 5 << 20;
            data = data.repeat(LARGE.div_ceil(data.len()));
        }

        let mut content = b"\x7fELF\x02\x01\x01".to_vec();
        content.resize(16, 0);
        content.extend([2, 0, 62, 0, 1, 0, 0, 0]);
        let segments_position = self.segments_position.map_or(HEADER_SIZE, Number::value);
        let sections_position = data_position + u64::try_from(data.len()).unwrap();
        for number in [self.entry.value(), segments_position, sections_position] {
            content.extend(number.to_le_bytes());
        }
        content.extend([0; 4]);
        let segment_size = self.segment_size.unwrap_or(SEGMENT_SIZE);
        let section_count = u16::try_from(self.unwritten.len()).unwrap();
        for number in [64, segment_size, count, 64, section_count, 0] {
            content.extend(number.to_le_bytes());
        }
        for segment in &self.segments {
            content.extend(u32::from(segment.kind % 5).to_le_bytes());
            content.extend([0; 4]);
            let data_size = u64::try_from(data.len()).unwrap();
            for number in [
                segment.position.map_or(data_position, Number::value),
                0,
                segment.address.value(),
                segment.file_size.map_or(data_size, Number::value),
                segment.memory_size.value(),
                0,
            ] {
                content.extend(number.to_le_bytes());
            }
        }
        content.extend(data);
        for (address, size) in &self.unwritten {
            content.extend([0, 0, 0, 0, 8, 0, 0, 0]);
            for number in [2, address.value(), 0, size.value(), 0, 0, 0] {
                content.extend(u64::to_le_bytes(number));
            }
        }
        content
    }
}

impl Kernel<'_> {
    /// Returns the content of the file.
    pub(super) fn content(&self) -> Vec<u8> {
        match self {
            Self::Any(content) => content.to_vec(),
            Self::Elf(elf) => elf.content(),
            Self::BzImage {
                version,
                load_flags,
                header,
            } => {
                const HEADER: usize = 0x1f1;
                let mut content = vec![0; HEADER];
                content.extend(*header);
                content.resize(content.len().max(1040), 0);
                content[0x202..0x206].copy_from_slice(b"HdrS");
                content[0x206..0x208].copy_from_slice(&version.to_le_bytes());
                content[0x236..0x238].copy_from_slice(&load_flags.to_le_bytes());
                content
            }
        }
    }
}

/// Returns an ELF file with this guest code.
pub(crate) fn kernel_with_code(code: &[u8]) -> Vec<u8> {
    const START: u64 = 2 << 20;
    let elf = Elf {
        entry: Number::Any(START),
        segments_position: None,
        segment_size: None,
        segments: vec![Segment {
            kind: 1,
            position: None,
            address: Number::Any(START),
            file_size: None,
            memory_size: Number::Any(4096),
        }],
        note: None,
        unwritten: Vec::new(),
        data: code,
        is_large: false,
    };
    elf.content()
}
