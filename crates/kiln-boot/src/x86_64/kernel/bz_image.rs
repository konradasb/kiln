//! Compressed Linux kernels in the bzImage format.
//!
//! The file begins with real-mode code, which Kiln does not use, and the setup header. The
//! remaining part decompresses the kernel. Kiln enters it in 64-bit mode, with a copy of the setup
//! header in the zero page.

use std::fs::File;

use kiln_memory::GuestMemory;
use kiln_units::{ByteSize, GuestAddress};
use zerocopy::FromBytes;

use super::{Entry, Kernel};
use crate::BootError;
use crate::image_loading::Image;
use crate::kernel::{PlacedKernel, read_structure};

/// The size of the first part of the file, which contains the setup header.
const FIRST_PART_SIZE: usize = 0x290;

/// The offset of the setup header, both in the file and in the zero page.
pub(in crate::x86_64) const HEADER_START: usize = 0x1f1;

/// The unit of the setup size in the header.
const SECTOR: u64 = 512;

/// The offset of the 64-bit entry point in the loaded part.
const ENTRY_OFFSET: ByteSize = ByteSize::from_bytes(0x200);

/// Protocol version 2.12, the first with a flag for the 64-bit entry point. Linux supports it since
/// version 3.8.
const OLDEST_VERSION: u16 = 0x020c;

/// The flag for the 64-bit entry point.
const HAS_64_BIT_ENTRY: u16 = 1;

/// The setup header of a bzImage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::x86_64) struct SetupHeader {
    /// The first part of the file, up to the end of the header.
    bytes: [u8; FIRST_PART_SIZE],
}

impl SetupHeader {
    /// Returns the bytes of the setup header.
    pub(in crate::x86_64) fn as_bytes(&self) -> &[u8] {
        // The header begins with a jump instruction over itself, whose operand determines the
        // length.
        let end = usize::from(self.field::<u8>(0x201)).saturating_add(0x202);
        self.bytes
            .get(HEADER_START..end.min(FIRST_PART_SIZE))
            .unwrap_or_default()
    }

    /// Returns the highest address at which the initramfs may end.
    pub(in crate::x86_64) fn last_initramfs_address(&self) -> GuestAddress {
        GuestAddress::new(self.field::<u32>(0x22c).into())
    }

    /// Returns the maximum length of the command line.
    pub(in crate::x86_64) fn arguments_limit(&self) -> u32 {
        self.field(0x238)
    }

    /// Returns the size of the real-mode part, which is not loaded.
    fn setup_size(&self) -> u64 {
        // For compatibility with very old kernels, 0 means 4.
        let sectors = match self.field::<u8>(HEADER_START) {
            0 => 4,
            sectors => u64::from(sectors),
        };
        sectors.saturating_add(1).saturating_mul(SECTOR)
    }

    /// Returns the size of the loaded part.
    fn payload_size(&self) -> ByteSize {
        ByteSize::from_bytes(u64::from(self.field::<u32>(0x1f4)).saturating_mul(16))
    }

    /// Returns the preferred load address.
    fn preferred_address(&self) -> GuestAddress {
        GuestAddress::new(self.field(0x258))
    }

    /// Returns the amount of memory that the decompression needs, from the load address on.
    fn unpacked_size(&self) -> ByteSize {
        ByteSize::from_bytes(self.field::<u32>(0x260).into())
    }

    /// Returns the field at an offset. All offsets are constants within the header.
    fn field<T: FromBytes + Default>(&self, offset: usize) -> T {
        self.bytes
            .get(offset..)
            .and_then(|bytes| T::read_from_prefix(bytes).ok())
            .map_or_default(|(field, _)| field)
    }
}

/// Reads the setup header of a kernel at a position in its file. Returns `None` if the kernel is
/// not a bzImage.
pub(super) fn read_header(file: &File, position: u64) -> Result<Option<SetupHeader>, BootError> {
    let bytes = read_structure(file, position)?;
    Ok(bytes
        .map(|bytes| SetupHeader { bytes })
        .filter(|header| header.field::<[u8; 4]>(0x202) == *b"HdrS"))
}

/// Places the kernel at its preferred load address. `position` is its start in the file.
pub(super) fn place<'file>(
    memory: &GuestMemory,
    file: &'file File,
    position: u64,
    header: SetupHeader,
) -> Result<Kernel<'file>, BootError> {
    if header.field::<u16>(0x206) < OLDEST_VERSION {
        return Err(BootError::UnsupportedKernel {
            problem: "it is older than Linux 3.8",
        });
    }
    if header.field::<u16>(0x236) & HAS_64_BIT_ENTRY == 0 {
        return Err(BootError::UnsupportedKernel {
            problem: "it has no 64-bit entry point",
        });
    }
    let start = header.preferred_address();
    let size = header.unpacked_size().max(header.payload_size());
    memory.host_range(start, size)?;
    let image = Image {
        file,
        position: position.saturating_add(header.setup_size()),
        size: header.payload_size(),
        address: start,
    };
    image.check(memory)?;
    let out_of_bounds = || BootError::InvalidKernel {
        problem: "its load address is out of bounds",
    };
    Ok(Kernel {
        placed: PlacedKernel {
            start,
            end: start.checked_add(size).ok_or_else(out_of_bounds)?,
            images: vec![image],
        },
        entry: Entry::Linux {
            address: start.checked_add(ENTRY_OFFSET).ok_or_else(out_of_bounds)?,
            header: Some(Box::new(header)),
        },
    })
}
