//! The copy of boot images into guest memory.
//!
//! The copy is limited by the memory bandwidth of the host. The loader therefore skips zeros,
//! because new guest memory is already zeroed. Up to half of a `vmlinux` can consist of zeros,
//! because the file may contain zero-initialised variables. Skipping them saves more than the copy
//! itself: the host does not have to allocate and clear this memory.
//!
//! The search for zeros must read them, which takes memory bandwidth too. The holes of a sparse
//! file are known without a read, because the file system records them.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::unix::fs::FileExt;

use kiln_memory::{GuestMemory, MemoryError, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use rustix::fs::{SeekFrom, seek};
use rustix::io::Errno;

/// The granularity at which zeros are skipped.
const BLOCK: usize = 64 << 10;

/// The minimum size of a hole that is skipped. A smaller hole is copied like data, because each
/// additional part of an image costs more than such a copy.
const MINIMUM_HOLE: u64 = 64 << 10;

/// The size of the reads in the search for zeros. The buffer fits into the L1 cache of any
/// processor, so only the page cache of the file uses memory bandwidth.
const WINDOW: usize = 16 << 10;

/// The size of the first read in a block. It is sufficient to identify almost all blocks with other
/// data, so few bytes are read twice.
const PROBE: usize = 512;

/// The number of bytes per block that [`Image::seems_zero`] checks.
const PROBE_AT_A_GLANCE: usize = 16;

/// A part of a file, and its target address in guest memory.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Image<'file> {
    /// The file.
    pub(crate) file: &'file File,
    /// The position in the file.
    pub(crate) position: u64,
    /// The size.
    pub(crate) size: ByteSize,
    /// The target address.
    pub(crate) address: GuestAddress,
}

impl Image<'_> {
    /// Checks that the target is RAM, and that the file is long enough.
    pub(crate) fn check(self, memory: &GuestMemory) -> Result<(), MemoryError> {
        memory.host_range(self.address, self.size)?;
        let metadata = self.file.metadata().map_err(|source| self.unread(source))?;
        let left = metadata.len().checked_sub(self.position);
        if metadata.is_file() && left.is_none_or(|left| left < self.size.as_u64()) {
            return Err(self.unread(io::ErrorKind::UnexpectedEof.into()));
        }
        Ok(())
    }

    /// Returns the part of the image whose target is in `range`, if there is one.
    pub(crate) fn part(self, range: RamRange) -> Option<Self> {
        let end = self.address.checked_add(self.size)?;
        let end = end.min(range.start.checked_add(range.size)?);
        let start = self.address.max(range.start);
        let start = start.checked_offset_from(self.address)?;
        let end = end.checked_offset_from(self.address)?;
        self.section(start.as_u64()..end.as_u64())
    }

    /// Returns whether the image occupies a complete range of guest memory.
    pub(crate) fn covers(&self, range: RamRange) -> bool {
        self.part(range).is_some_and(|part| part.size == range.size)
    }

    /// Returns the part of the image with these offsets, or `None` if the range is empty.
    fn section(self, offsets: Range<u64>) -> Option<Self> {
        let size = offsets.end.checked_sub(offsets.start)?;
        let offset = ByteSize::from_bytes(offsets.start);
        (size > 0).then_some(Self {
            position: self.position.checked_add(offsets.start)?,
            size: ByteSize::from_bytes(size),
            address: self.address.checked_add(offset)?,
            ..self
        })
    }

    /// Splits the image at a guest address, into the parts below and above it.
    pub(crate) fn split_at(self, address: GuestAddress) -> (Option<Self>, Option<Self>) {
        let below = RamRange {
            start: GuestAddress::default(),
            size: ByteSize::from_bytes(address.as_u64()),
        };
        let above = RamRange {
            start: address,
            size: ByteSize::from_bytes(u64::MAX.saturating_sub(address.as_u64())),
        };
        (self.part(below), self.part(above))
    }

    /// Returns the parts of the image outside the large holes of its file, in ascending order. The
    /// holes contain zeros, like new guest memory.
    ///
    /// This function moves the file position. If the file system does not report holes, the result
    /// is the complete image.
    pub(crate) fn without_holes(self) -> Vec<Self> {
        let Some(end) = self.position.checked_add(self.size.as_u64()) else {
            return vec![self];
        };
        let mut parts = Vec::new();
        let mut add = |positions: Range<u64>| {
            let offset = |position: u64| position.saturating_sub(self.position);
            parts.extend(self.section(offset(positions.start)..offset(positions.end)));
        };
        let mut part_from = self.position;
        let mut searched = self.position;
        while let Some(hole) = next_hole(self.file, searched, end) {
            if hole.end.saturating_sub(hole.start) >= MINIMUM_HOLE {
                add(part_from..hole.start);
                part_from = hole.end;
            }
            searched = hole.end;
        }
        add(part_from..end);
        parts
    }

    /// Returns whether the image probably contains only zeros, based on a few bytes of each block.
    pub(crate) fn seems_zero(self) -> bool {
        let mut probe = [0; PROBE_AT_A_GLANCE];
        let mut offsets = (0..self.size.as_u64()).step_by(BLOCK);
        offsets.all(|offset| {
            let position = self.position.saturating_add(offset);
            // An unreadable part counts as data, so the load reports the error early.
            let read = self.file.read_exact_at(&mut probe, position);
            read.is_ok() && probe == [0; PROBE_AT_A_GLANCE]
        })
    }

    /// Copies the complete image into guest memory, including zeros.
    ///
    /// # Errors
    ///
    /// Fails if the target is not RAM, or if the file cannot be read or is too short.
    pub(crate) fn load_all(self, memory: &GuestMemory) -> Result<(), MemoryError> {
        self.copy(memory, 0..self.size.as_u64())
    }

    /// Copies the image into guest memory without its zero blocks. The target must be zeroed
    /// memory.
    ///
    /// # Errors
    ///
    /// Fails if the target is not RAM, or if the file cannot be read or is too short.
    pub(crate) fn load(self, memory: &GuestMemory) -> Result<(), MemoryError> {
        memory.host_range(self.address, self.size)?;
        let end = self.size.as_u64();
        let mut window = vec![0; WINDOW];
        // Consecutive blocks are copied together.
        let mut copy_from = 0;
        let mut offset = 0;
        while offset < end {
            let next = offset
                .saturating_add(ByteSize::from_usize(BLOCK).as_u64())
                .min(end);
            if self.is_zero(offset..next, &mut window)? {
                self.copy(memory, copy_from..offset)?;
                copy_from = next;
            }
            offset = next;
        }
        self.copy(memory, copy_from..end)
    }

    /// Creates the error for a failed read.
    fn unread(self, source: io::Error) -> MemoryError {
        MemoryError::File {
            address: self.address,
            size: self.size,
            source,
        }
    }

    /// Returns whether the image contains only zeros.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or is too short.
    pub(crate) fn is_all_zero(self) -> Result<bool, MemoryError> {
        self.is_zero(0..self.size.as_u64(), &mut vec![0; WINDOW])
    }

    /// Returns whether a range of offsets contains only zeros. `window` is the read buffer.
    fn is_zero(self, range: Range<u64>, window: &mut [u8]) -> Result<bool, MemoryError> {
        let mut offset = range.start;
        let mut most = PROBE;
        while offset < range.end {
            let left = ByteSize::from_bytes(range.end.saturating_sub(offset)).as_usize();
            let length = left.min(most).min(window.len());
            let bytes = &mut window[..length];
            let read = self
                .file
                .read_exact_at(bytes, self.position.saturating_add(offset));
            read.map_err(|source| self.unread(source))?;
            // The fold has no branch per byte, so the compiler can vectorise it.
            if bytes.iter().fold(0, |all, byte| all | byte) != 0 {
                return Ok(false);
            }
            offset = offset.saturating_add(ByteSize::from_usize(length).as_u64());
            most = WINDOW;
        }
        Ok(true)
    }

    /// Copies a range of offsets.
    fn copy(self, memory: &GuestMemory, range: Range<u64>) -> Result<(), MemoryError> {
        if range.is_empty() {
            return Ok(());
        }
        let size = ByteSize::from_bytes(range.end.saturating_sub(range.start));
        let offset = ByteSize::from_bytes(range.start);
        let address = self
            .address
            .checked_add(offset)
            .ok_or(MemoryError::OutOfBounds {
                address: self.address,
                size: self.size,
            })?;
        let position = self.position.saturating_add(range.start);
        memory.read_from_file(address, size, self.file, position)
    }
}

/// Returns the first hole of a file between two positions, or `None` if there is none or the file
/// system does not report holes.
fn next_hole(file: &File, from: u64, end: u64) -> Option<Range<u64>> {
    let start = seek(file, SeekFrom::Hole(from)).ok()?;
    let data = match seek(file, SeekFrom::Data(start)) {
        // No data follows the hole, so it reaches the end of the file. A file that was truncated
        // must not appear as a hole, but cause an error at the first read.
        Err(Errno::NXIO) => seek(file, SeekFrom::End(0))
            .ok()
            .filter(|size| *size >= end)?,
        found => found.ok()?,
    };
    let hole = start..data.min(end);
    (!hole.is_empty()).then_some(hole)
}

#[cfg(test)]
mod tests {
    use kiln_memory::{Backing, x86_64_layout};
    use kiln_test_files::unlinked_file;
    use proptest::collection::vec;
    use proptest::{prop_assert, proptest};

    use super::*;

    #[test]
    fn a_loaded_image_matches_the_file() {
        // The last byte of one block is not zero, between long runs of zeros.
        let mut bytes = vec![0_u8; (9 << 20) + 1234];
        for (index, byte) in (1..=250_u8).cycle().take(3 << 20).enumerate() {
            bytes[index + 5000] = byte;
        }
        bytes[(4 << 20) + BLOCK - 1] = 7;
        *bytes.last_mut().unwrap() = 9;
        let file = unlinked_file(&[&[0xaa; 100], bytes.as_slice()].concat());
        let layout = x86_64_layout(ByteSize::from_mib(16));
        let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
        let image = Image {
            file: &file,
            position: 100,
            size: ByteSize::from_usize(bytes.len()),
            address: GuestAddress::new(0x12_3456),
        };
        image.check(&memory).unwrap();
        image.load(&memory).unwrap();
        let mut loaded = vec![1; bytes.len()];
        memory.read_bytes(image.address, &mut loaded).unwrap();
        assert!(loaded == bytes, "guest memory must match the file");
    }

    /// Returns a sparse file of 1 MiB with 4 KiB of data at each of these offsets in KiB.
    fn sparse_file(data_at_kib: &[u64]) -> File {
        let file = unlinked_file(&[]);
        file.set_len(1 << 20).unwrap();
        for offset in data_at_kib {
            file.write_all_at(&[1; 4096], offset << 10).unwrap();
        }
        file
    }

    #[test]
    fn large_holes_are_left_out() {
        let parts = |data_at_kib: &[u64], position_kib: u64| {
            let file = sparse_file(data_at_kib);
            let image = Image {
                file: &file,
                position: position_kib << 10,
                size: ByteSize::from_kib(512),
                address: GuestAddress::new(16 << 20),
            };
            let parts = image.without_holes();
            let shift = |part: &Image<'_>| {
                assert_eq!(
                    part.address.as_u64() - (16 << 20),
                    part.position - (position_kib << 10)
                );
                (part.position >> 10, part.size.as_u64() >> 10)
            };
            parts.iter().map(shift).collect::<Vec<_>>()
        };
        // The hole of 60 KiB after the first data is too small.
        assert_eq!(parts(&[0, 64, 256], 0), [(0, 68), (256, 4)]);
        // The image begins and ends in holes, or in data.
        assert_eq!(parts(&[0, 200, 900], 100), [(200, 4)]);
        assert_eq!(parts(&[100, 608], 100), [(100, 4), (608, 4)]);
        assert_eq!(parts(&[0], 100), []);
        // The image and the file end in the same hole.
        assert_eq!(parts(&[600], 512), [(600, 4)]);
    }

    proptest! {
        #[test]
        fn a_sparse_file_loses_no_data(
            data_at_page in vec(0..256_u64, 0..12),
            first_page in 0..256_u64,
            pages in 1..256_u64,
        ) {
            let data_at_kib: Vec<_> = data_at_page.iter().map(|page| page * 4).collect();
            let file = sparse_file(&data_at_kib);
            let image = Image {
                file: &file,
                position: first_page << 12,
                size: ByteSize::from_bytes(pages.min(256 - first_page) << 12),
                address: GuestAddress::new(1 << 20),
            };
            let memory = GuestMemory::new(&x86_64_layout(ByteSize::from_mib(4)), Backing::Private);
            let memory = memory.unwrap();
            for part in image.without_holes() {
                part.load(&memory).unwrap();
            }
            let mut loaded = vec![0; image.size.as_usize()];
            memory.read_bytes(image.address, &mut loaded).unwrap();
            let mut expected = vec![0; image.size.as_usize()];
            file.read_exact_at(&mut expected, image.position).unwrap();
            prop_assert!(loaded == expected);
        }
    }

    #[test]
    fn a_truncated_file_is_not_a_hole() {
        let file = sparse_file(&[0]);
        file.set_len(256 << 10).unwrap();
        let image = Image {
            file: &file,
            position: 0,
            size: ByteSize::from_kib(512),
            address: GuestAddress::new(0),
        };
        let sizes = image.without_holes().into_iter().map(|part| part.size);
        assert_eq!(sizes.collect::<Vec<_>>(), [ByteSize::from_kib(512)]);
    }

    #[test]
    fn seems_zero_checks_the_first_bytes_of_blocks() {
        let seems_zero = |position: usize| {
            let mut bytes = vec![0; 3 * BLOCK];
            bytes[position] = 1;
            let file = unlinked_file(&bytes);
            let image = Image {
                file: &file,
                position: 0,
                size: ByteSize::from_usize(bytes.len()),
                address: GuestAddress::default(),
            };
            image.seems_zero()
        };
        assert!(!seems_zero(0) && !seems_zero(2 * BLOCK + 15));
        assert!(seems_zero(2 * BLOCK + 16));
    }

    #[test]
    fn a_file_that_is_too_short_is_an_error() {
        let file = unlinked_file(&[0; 1000]);
        let layout = x86_64_layout(ByteSize::from_mib(1));
        let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
        let image = Image {
            file: &file,
            position: 0,
            size: ByteSize::from_bytes(1001),
            address: GuestAddress::new(0),
        };
        for result in [image.check(&memory), image.load(&memory)] {
            assert!(matches!(result, Err(MemoryError::File { .. })));
        }
        let beyond = Image {
            size: ByteSize::from_mib(2),
            ..image
        };
        let refused = beyond.check(&memory);
        assert!(matches!(refused, Err(MemoryError::OutOfBounds { .. })));
    }
}
