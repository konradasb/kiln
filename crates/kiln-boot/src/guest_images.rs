//! Loading of the kernel and the initramfs, before or after the start of the guest.
//!
//! The copy of these files is the longest part of a VM start. However, a kernel needs only a part
//! of its image at first. Linux accesses most of the image after a few milliseconds, and some parts
//! never. The guest can therefore start before the images are loaded. If a vCPU accesses a missing
//! piece, it waits, and this piece is loaded next.

use std::{io, thread};

use kiln_memory::{Backing, GuestMemory, MemoryError, RamRange, WithheldMemory};
use kiln_units::{ByteSize, GuestAddress};

use crate::BootError;
#[cfg(target_arch = "aarch64")]
use crate::aarch64::CompressedImage;
use crate::image_loading::Image;

/// The size of a piece, which is the size of a huge page. Each piece can thus be mapped as one.
const PIECE: u64 = 2 << 20;

/// The files to load into guest memory. They are validated, but not loaded yet.
#[derive(Clone, Debug, Default)]
pub struct GuestImages<'file> {
    /// The files, in reverse order of their expected use.
    images: Vec<Image<'file>>,
    /// The pieces of guest memory inside the holes of sparse files.
    holes: Vec<RamRange>,
    /// The kernel, if Kiln has to decompress it. A `bzImage` on x86-64 decompresses itself.
    #[cfg(target_arch = "aarch64")]
    compressed_kernel: Option<CompressedImage<'file>>,
}

/// Images that are loaded while the guest runs.
#[derive(Debug)]
pub struct WithheldImages<'file> {
    /// The images.
    images: Vec<Image<'file>>,
    /// The withheld ranges of guest memory.
    memory: WithheldMemory,
    /// The staging area in which pieces are assembled.
    staging: GuestMemory,
    /// The missing pieces, in reverse order of loading.
    missing: Vec<RamRange>,
    /// The missing pieces that probably contain only zeros. They are loaded after all others.
    missing_zeros: Vec<RamRange>,
    /// Whether the guest has waited for a piece, so its first vCPU has already run.
    has_waited: bool,
}

/// The next piece to load.
#[derive(Clone, Copy, Debug)]
enum NextPiece {
    /// A piece that the guest waits for, or that contains other data than zeros.
    Needed(RamRange),
    /// A piece that probably contains only zeros, and that the guest has not accessed.
    SeemsZero(RamRange),
}

impl<'file> GuestImages<'file> {
    /// Adds validated images. The guest is expected to use them earlier than the images added
    /// before, and in reverse order.
    ///
    /// The holes of sparse files are left out. Their memory remains new memory, which is neither
    /// withheld nor loaded.
    ///
    /// The part in the first piece of guest memory is loaded immediately. This piece cannot be
    /// withheld, because it also contains the boot tables. The caller must write these tables
    /// afterwards.
    pub(crate) fn add(
        &mut self,
        images: &[Image<'file>],
        memory: &GuestMemory,
    ) -> Result<(), MemoryError> {
        for image in images {
            let (first, rest) = image.split_at(GuestAddress::new(PIECE));
            if let Some(first) = first {
                first.load(memory)?;
            }
            let Some(rest) = rest else {
                continue;
            };
            let parts = rest.without_holes();
            let mut holes = pieces(&[rest], memory);
            let with_data = pieces(&parts, memory);
            // A piece at the edge of the image also contains other memory of the kernel.
            holes.retain(|piece| !with_data.contains(piece) && rest.covers(*piece));
            self.holes.extend(holes);
            self.images.extend(parts);
        }
        Ok(())
    }

    /// Returns the pieces of guest memory inside the holes of sparse files. A guest may never use
    /// them, so they are not worth an allocation in advance.
    pub(crate) fn holes(&self) -> &[RamRange] {
        &self.holes
    }

    /// Adds a compressed kernel, if there is one.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn set_compressed_kernel(&mut self, kernel: Option<CompressedImage<'file>>) {
        self.compressed_kernel = kernel;
    }

    /// Returns whether [`Self::load`] decompresses the kernel. Such images cannot be withheld,
    /// because the pieces of the kernel can only be created in order.
    #[must_use]
    pub fn has_compressed_kernel(&self) -> bool {
        #[cfg(target_arch = "aarch64")]
        let is_compressed = self.compressed_kernel.is_some();
        #[cfg(not(target_arch = "aarch64"))]
        let is_compressed = false;
        is_compressed
    }

    /// Loads the images into the guest memory for which they were prepared.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read or was truncated, or if a compressed kernel is invalid.
    pub fn load(&self, memory: &GuestMemory) -> Result<(), BootError> {
        for image in &self.images {
            image.load(memory)?;
        }
        #[cfg(target_arch = "aarch64")]
        if let Some(kernel) = &self.compressed_kernel {
            kernel.load(memory)?;
        }
        Ok(())
    }

    /// Withholds the memory of the images: every access to it blocks until the piece is loaded. The
    /// guest can then run during [`WithheldImages::load`].
    ///
    /// # Errors
    ///
    /// Fails if the memory is shared with other processes, if the host kernel is too old or does
    /// not permit `userfaultfd`, or if the kernel is compressed. Guest memory is unchanged in this
    /// case.
    pub fn withhold(&self, memory: &GuestMemory) -> Result<WithheldImages<'file>, MemoryError> {
        // The host kernel can move pages only to private memory, and would refuse the first piece.
        if memory.file().is_some() || self.has_compressed_kernel() {
            return Err(MemoryError::Host {
                action: "move pages into",
                size: ByteSize::from_bytes(PIECE),
                source: io::ErrorKind::Unsupported.into(),
            });
        }
        let missing = pieces(&self.images, memory);
        let mut ranges: Vec<RamRange> = Vec::new();
        let mut in_order = missing.clone();
        in_order.sort_by_key(|piece| piece.start);
        for piece in in_order {
            match ranges.last_mut() {
                Some(last) if last.start.checked_add(last.size) == Some(piece.start) => {
                    last.size = last.size.checked_add(piece.size).unwrap_or(last.size);
                }
                _ => ranges.push(piece),
            }
        }
        let staging = GuestMemory::new(&ranges, Backing::Staging)?;
        Ok(WithheldImages {
            images: self.images.clone(),
            memory: WithheldMemory::new(memory, &ranges)?,
            staging,
            missing,
            missing_zeros: Vec::new(),
            has_waited: false,
        })
    }
}

impl WithheldImages<'_> {
    /// Loads the missing pieces while the guest runs.
    ///
    /// Returns the skipped pieces. They contain only zeros, and the guest did not access them
    /// before all other pieces were loaded. When this value is dropped, they become normal zeroed
    /// memory, which the guest may never use.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read or was truncated. The caller must then end the guest before
    /// it drops this value. Until then, accesses to missing pieces block. Afterwards, they would
    /// return zeros.
    pub fn load(&mut self) -> Result<Vec<RamRange>, MemoryError> {
        let mut left_out = Vec::new();
        while let Some(next) = self.next_piece() {
            if !self.has_waited {
                // Linux may have placed the new vCPU thread on this CPU, where it would otherwise
                // wait for up to 12 ms, the time slice of this thread during a start.
                thread::yield_now();
            }
            match next {
                NextPiece::Needed(piece) => self.load_piece(piece)?,
                NextPiece::SeemsZero(piece) => {
                    if self.is_zero(piece)? {
                        left_out.push(piece);
                    } else {
                        self.load_piece(piece)?;
                    }
                }
            }
        }
        Ok(left_out)
    }

    /// Removes and returns the next piece. Pieces that the guest waits for come first.
    fn next_piece(&mut self) -> Option<NextPiece> {
        loop {
            while let Some(wanted) = self.memory.take_wanted() {
                self.has_waited = true;
                for missing in [&mut self.missing, &mut self.missing_zeros] {
                    let index = missing.iter().position(|piece| piece.contains(wanted));
                    if let Some(index) = index {
                        return Some(NextPiece::Needed(missing.remove(index)));
                    }
                }
            }
            let Some(piece) = self.missing.pop() else {
                return self.missing_zeros.pop().map(NextPiece::SeemsZero);
            };
            // Zero-initialised variables. They are large in total, and a kernel needs its code
            // earlier.
            if !self.parts(piece).all(Image::seems_zero) {
                return Some(NextPiece::Needed(piece));
            }
            self.missing_zeros.push(piece);
        }
    }

    /// Returns whether a piece contains only zeros.
    fn is_zero(&self, piece: RamRange) -> Result<bool, MemoryError> {
        for part in self.parts(piece) {
            if !part.is_all_zero()? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Loads a piece, and provides it to the guest.
    fn load_piece(&self, piece: RamRange) -> Result<(), MemoryError> {
        // A page fault of a system call holds the lock of the whole address space while the kernel
        // clears a huge page, for 0.4 ms. A fault of the program itself does not.
        self.staging.write_bytes(piece.start, &[0])?;
        for part in self.parts(piece) {
            // The complete piece is provided in any case, so a detailed search for zeros costs more
            // than it saves.
            if part.seems_zero() {
                part.load(&self.staging)?;
            } else {
                part.load_all(&self.staging)?;
            }
        }
        // Unwritten parts of the staging area are holes, which cannot be moved. Holes in guest
        // memory are undesirable too: after a read, Linux maps its shared huge zero page there, and
        // splits the mapping into small pages at the first write.
        self.staging.touch(piece)?;
        self.memory.provide(&self.staging, piece)
    }

    /// Returns the parts of the images in a piece.
    fn parts(&self, piece: RamRange) -> impl Iterator<Item = Image<'_>> {
        self.images
            .iter()
            .filter_map(move |image| image.part(piece))
    }
}

/// Returns the pieces of guest memory that contain a part of an image, in reverse order of
/// their expected use.
///
/// Linux starts in the last segment of its image, which contains the code and data for the
/// early boot. In the previous segment, the parts for the early boot are also at the end.
fn pieces(images: &[Image<'_>], memory: &GuestMemory) -> Vec<RamRange> {
    let mut pieces = Vec::new();
    for image in images {
        let mut offset = 0;
        while offset < image.size.as_u64() {
            let address = image.address.checked_add(ByteSize::from_bytes(offset));
            let Some(piece) = address.and_then(|address| piece_at(memory, address)) else {
                break;
            };
            if !pieces.contains(&piece) {
                pieces.push(piece);
            }
            let end = piece.start.checked_add(piece.size);
            let next = end.and_then(|end| end.checked_offset_from(image.address));
            offset = next.map_or(u64::MAX, ByteSize::as_u64);
        }
    }
    pieces
}

/// Returns the piece of RAM that contains an address. Returns `None` if the address is not RAM.
fn piece_at(memory: &GuestMemory, address: GuestAddress) -> Option<RamRange> {
    let start = GuestAddress::new(address.as_u64() / PIECE * PIECE);
    memory.boot_ranges().find_map(|range| {
        let end = range.start.checked_add(range.size)?;
        if !range.contains(address) {
            return None;
        }
        let start = start.max(range.start);
        let left = end.checked_offset_from(start)?;
        let size = left.min(ByteSize::from_bytes(PIECE));
        Some(RamRange { start, size })
    })
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::FileExt;

    use kiln_memory::x86_64_layout;
    use kiln_test_files::unlinked_file;

    use super::*;

    /// The size of guest memory in the tests, which is not a multiple of the piece size.
    const RAM: ByteSize = ByteSize::from_kib((13 << 10) + 8);

    /// Returns varying bytes with a long run of zeros.
    fn content(size: usize) -> Vec<u8> {
        let mut bytes: Vec<u8> = (1..=251).cycle().take(size).collect();
        bytes[3 << 20..(7 << 20) + 5].fill(0);
        bytes
    }

    fn memory() -> GuestMemory {
        GuestMemory::new(&x86_64_layout(RAM), Backing::Private).unwrap()
    }

    /// Returns two images: a small one at the end of RAM, and a large one that begins within a
    /// piece and ends in the piece of the small one.
    fn images<'file>(small: &'file File, large: &'file File) -> GuestImages<'file> {
        let image = |file, address, size| Image {
            file,
            position: 0,
            size: ByteSize::from_bytes(size),
            address: GuestAddress::new(address),
        };
        GuestImages {
            images: vec![
                image(small, (13 << 20) + 0x1000, 0x1000),
                image(large, (2 << 20) + 0x3000, 10 << 20),
            ],
            ..GuestImages::default()
        }
    }

    #[test]
    fn the_first_piece_is_loaded_immediately() {
        let bytes = content(8 << 20);
        let file = unlinked_file(&bytes);
        let image = Image {
            file: &file,
            position: 0,
            size: ByteSize::from_usize(bytes.len()),
            address: GuestAddress::new(1 << 20),
        };
        let memory = memory();
        let mut images = GuestImages::default();
        images.add(&[image], &memory).unwrap();
        let first_bytes =
            |address: u64| memory.read::<[u8; 8]>(GuestAddress::new(address)).unwrap();
        assert_eq!(first_bytes(1 << 20), bytes[..8]);
        assert_eq!(first_bytes((2 << 20) - 8), bytes[(1 << 20) - 8..1 << 20]);
        assert_eq!(first_bytes(2 << 20), [0; 8]);
        images.load(&memory).unwrap();
        assert_eq!(first_bytes(2 << 20), bytes[1 << 20..][..8]);
    }

    #[test]
    fn pieces_cover_each_image_once() {
        let file = unlinked_file(&[]);
        let images = images(&file, &file);
        let pieces = pieces(&images.images, &memory()).into_iter();
        let in_pages: Vec<_> = pieces
            .map(|piece| (piece.start.as_u64() >> 12, piece.size.as_u64() >> 12))
            .collect();
        let last = (0xc00, 0x102);
        let whole = [0x200, 0x400, 0x600, 0x800, 0xa00].map(|page| (page, 0x200));
        assert_eq!(in_pages, [&[last][..], &whole].concat());
    }

    #[test]
    fn images_in_shared_memory_are_not_withheld() {
        let file = unlinked_file(&[]);
        let memory = GuestMemory::new(&x86_64_layout(RAM), Backing::Memfd).unwrap();
        let error = images(&file, &file).withhold(&memory).unwrap_err();
        assert!(matches!(error, MemoryError::Host { .. }), "{error}");
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn a_running_guest_finds_the_same_memory_as_after_a_complete_load() {
        let (small, large) = (vec![7; 0x1000], content(10 << 20));
        let files = [&small, &large].map(|content| unlinked_file(content));
        let images = images(&files[0], &files[1]);
        let (before, during) = (memory(), memory());
        images.load(&before).unwrap();
        let mut withheld = images.withhold(&during).unwrap();
        thread::scope(|scope| {
            let guest = scope.spawn(|| {
                // Read every page, in another order than that of loading.
                let pages = RAM.as_u64() / 4096;
                let order = (0..pages).map(|page| page * 1021 % pages);
                order
                    .filter(|page| {
                        let address = GuestAddress::new(page * 4096);
                        let read = |memory: &GuestMemory| memory.read::<[u8; 4096]>(address);
                        read(&before).unwrap() != read(&during).unwrap()
                    })
                    .count()
            });
            thread::sleep(std::time::Duration::from_millis(5));
            assert!(!guest.is_finished(), "no piece is loaded yet");
            withheld.load().unwrap();
            drop(withheld);
            assert_eq!(guest.join().unwrap(), 0);
        });
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn holes_of_a_file_are_neither_withheld_nor_loaded() {
        let bytes = content(10 << 20);
        let file = unlinked_file(&bytes[..3 << 20]);
        file.write_all_at(&bytes[8 << 20..], 8 << 20).unwrap();
        let image = Image {
            file: &file,
            position: 0,
            size: ByteSize::from_usize(bytes.len()),
            address: GuestAddress::new(2 << 20),
        };
        let memory = memory();
        let mut images = GuestImages::default();
        images.add(&[image], &memory).unwrap();
        let holes = images.holes().iter().map(|hole| hole.start.as_u64() >> 20);
        assert_eq!(holes.collect::<Vec<_>>(), [6, 8]);
        let mut withheld = images.withhold(&memory).unwrap();
        // The hole is at guest addresses from 5 MiB to 10 MiB. An access to a withheld piece would
        // block here.
        let in_hole = GuestAddress::new(7 << 20);
        assert_eq!(memory.read::<u64>(in_hole).unwrap(), 0);
        assert_eq!(withheld.load().unwrap(), []);
        let mut loaded = vec![1; bytes.len()];
        memory.read_bytes(image.address, &mut loaded).unwrap();
        let mut expected = bytes;
        expected[3 << 20..8 << 20].fill(0);
        assert!(loaded == expected, "guest memory must match the file");
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn unused_zero_pieces_are_skipped() {
        let mut bytes = content(10 << 20);
        let left_out = |bytes: &[u8]| {
            let files = [&[7; 0x1000], bytes].map(unlinked_file);
            let memory = memory();
            let mut withheld = images(&files[0], &files[1]).withhold(&memory).unwrap();
            let pieces = withheld.load().unwrap();
            drop(withheld);
            let mut loaded = vec![1; bytes.len()];
            let address = GuestAddress::new((2 << 20) + 0x3000);
            memory.read_bytes(address, &mut loaded).unwrap();
            assert!(loaded == bytes, "guest memory must match the file");
            let starts = pieces.iter().map(|piece| piece.start.as_u64() >> 20);
            starts.collect::<Vec<_>>()
        };
        // The zeros are at guest addresses from 5 MiB + 12 KiB to 9 MiB + 12 KiB.
        assert_eq!(left_out(&bytes), [6]);
        // A byte outside the probed positions.
        bytes[(5 << 20) + 12_345] = 1;
        assert_eq!(left_out(&bytes), [0; 0]);
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn a_truncated_file_is_an_error() {
        let files = [vec![7; 0x1000], content(10 << 20)].map(|content| unlinked_file(&content));
        let memory = memory();
        let mut withheld = images(&files[0], &files[1]).withhold(&memory).unwrap();
        files[1].set_len(5 << 20).unwrap();
        let failed = withheld.load();
        assert!(matches!(failed, Err(MemoryError::File { .. })));
        drop(withheld);
        // Accesses do not block any more.
        assert_eq!(memory.read::<u64>(GuestAddress::new(3 << 20)).unwrap(), 0);
    }
}
