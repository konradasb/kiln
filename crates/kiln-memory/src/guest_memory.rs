//! The RAM of a guest, with access by guest address.

mod attached_files;
mod content;
mod creation;
mod file_sizes;
mod huge_pages;
mod plugging;
mod residency;
mod whole_file;

use std::fs::File;
use std::io;
use std::sync::{Arc, OnceLock};

use kiln_units::{ByteSize, GuestAddress};
use zerocopy::{FromBytes, Immutable, IntoBytes};

use crate::host_range::{HostRange, WritableHostRange};
use crate::mapping::Mapping;
use crate::plugged_blocks::PluggedBlocks;
use crate::present_pages::PresentPages;
use crate::shared_write_log::SharedWriteLog;
use crate::written_pages::WrittenPages;
use crate::{MemoryError, RamRange};
use attached_files::AttachedFiles;
pub use attached_files::{AttachedFile, FileAccess, FileToAttach};
use content::Content;
pub use content::MemoryState;
use file_sizes::FileSizes;
pub use huge_pages::Repair;
pub use whole_file::{FilePlace, PageRun};

/// The RAM of a guest. Clones refer to the same memory, so that each device and thread can own one.
#[derive(Clone, Debug)]
pub struct GuestMemory {
    /// The state that the clones share.
    shared: Arc<Shared>,
}

/// The shared state of the clones of a [`GuestMemory`].
#[derive(Debug)]
struct Shared {
    /// The regions of RAM in ascending address order.
    regions: Vec<Region>,
    /// The attached files behind the RAM.
    files: AttachedFiles,
    /// The file that contains all regions consecutively without gaps, for file-backed memory.
    file: Option<File>,
    /// The page table reader that identifies unused pages, after [`GuestMemory::open_page_table`].
    present: OnceLock<PresentPages>,
    /// Whether the memory has its correct content.
    content: Content,
    /// The sizes of the files that contain RAM.
    sizes: FileSizes,
    /// Whether forked processes do not inherit the memory.
    stays_here: bool,
    /// The log for the writes of other processes, after [`GuestMemory::open_write_log`].
    write_log: OnceLock<SharedWriteLog>,
}

/// A range of RAM and its mapping.
#[derive(Debug)]
struct Region {
    /// The guest addresses.
    range: RamRange,
    /// The mapping.
    mapping: Mapping,
    /// The pages that Kiln wrote to, if they are tracked.
    written: OnceLock<WrittenPages>,
    /// The plugged blocks, for a region with hotplugged memory.
    plugged: Option<PluggedBlocks>,
}

impl Region {
    /// Marks bytes as written, if writes are tracked.
    fn mark_written(&self, offset: usize, size: ByteSize) {
        if let Some(written) = self.written.get() {
            written.mark(offset, size);
        }
    }

    /// Returns whether these bytes are plugged, provided that they are in the region.
    fn has(&self, offset: usize, size: ByteSize) -> bool {
        let plugged = self.plugged.as_ref();
        plugged.is_none_or(|blocks| blocks.has_all(offset, size))
    }
}

/// The pages of a region that Kiln or another process wrote to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WrittenRange {
    /// The region.
    pub range: RamRange,
    /// A bitmap with one bit for each 4 KiB page, in the format of KVM's dirty log: the lowest bit
    /// of the first word is the first page.
    pub pages: Vec<u64>,
}

impl GuestMemory {
    /// Calls a function that forks this process for a purpose other than a copy of the VM. The new
    /// processes do not inherit the memory. Otherwise the memory would become copy-on-write, and
    /// the first write of the guest to each page would cause a page fault.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the operation. The memory may then stay excluded from all later
    /// forks.
    ///
    /// # Safety
    ///
    /// A process that is forked while the memory is excluded must neither access the memory nor
    /// drop the last `GuestMemory` that refers to it. The addresses are unmapped in that process,
    /// or belong to a later mapping, which the drop would unmap.
    pub unsafe fn exclude_from_forks<T>(&self, fork: impl FnOnce() -> T) -> Result<T, MemoryError> {
        let for_each = |change: fn(&Mapping) -> io::Result<()>| {
            self.shared.regions.iter().try_for_each(|region| {
                change(&region.mapping).map_err(|source| MemoryError::Host {
                    action: "exclude from forks",
                    size: region.range.size,
                    source,
                })
            })
        };
        for_each(Mapping::keep_from_forks)?;
        let result = fork();
        if !self.shared.stays_here {
            for_each(Mapping::include_in_forks)?;
        }
        Ok(result)
    }

    /// Returns the ranges of boot memory in ascending order.
    pub fn boot_ranges(&self) -> impl Iterator<Item = RamRange> {
        let regions = self.shared.regions.iter();
        let always_there = regions.filter(|region| region.plugged.is_none());
        always_there.map(|region| region.range)
    }

    /// Returns each region and its mapping in ascending address order. The last region may be
    /// partially plugged ([`Self::plug`]).
    pub fn regions(&self) -> impl Iterator<Item = (RamRange, HostRange<'_>)> {
        self.shared.regions.iter().filter_map(|region| {
            let host = HostRange::new(&region.mapping, 0, region.range.size)?;
            Some((region.range, host))
        })
    }

    /// Returns the file that contains all regions consecutively, or `None` for
    /// [`Backing::Private`](crate::Backing::Private).
    #[must_use]
    pub fn file(&self) -> Option<&File> {
        self.shared.file.as_ref()
    }

    /// Opens the page table of this process, so that [`Self::write_to_file`] can skip unused pages.
    /// The thread that writes the file may no longer have permission to open it.
    ///
    /// Without the table, for example in a forked process, the whole memory is read if the host has
    /// swap space. Memory in a file does not need the table, which also lacks the pages that only
    /// other processes have accessed: the file itself reports its unused parts.
    pub fn open_page_table(&self) {
        if self.shared.file.is_some() {
            return;
        }
        if let Some(pages) = PresentPages::open() {
            // An existing table is equivalent.
            let _ = self.shared.present.set(pages);
        }
    }

    /// Starts to track the pages that are written through this value and its clones. Has no effect
    /// if tracking is already active.
    pub fn track_written_pages(&self) {
        for region in &self.shared.regions {
            region
                .written
                .get_or_init(|| WrittenPages::new(region.range.size));
        }
    }

    /// Returns whether [`Self::track_written_pages`] was called.
    pub(crate) fn tracks_written_pages(&self) -> bool {
        // The regions are tracked one after another, and the last one may be missing for a moment.
        let mut regions = self.shared.regions.iter();
        regions.any(|region| region.written.get().is_some())
    }

    /// Creates the log in which other processes with access to the memory can record their writes.
    /// Has no effect if there is one.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot provide the log.
    pub fn open_write_log(&self) -> Result<(), MemoryError> {
        if self.shared.write_log.get().is_none() {
            let ranges = self.shared.regions.iter().map(|region| region.range);
            let log = SharedWriteLog::for_ranges(ranges)?;
            // An existing log is equivalent.
            let _ = self.shared.write_log.set(log);
        }
        Ok(())
    }

    /// Returns the log for the writes of other processes, after [`Self::open_write_log`].
    #[must_use]
    pub fn write_log(&self) -> Option<&SharedWriteLog> {
        self.shared.write_log.get()
    }

    /// Returns the pages written since the previous call, and resets them. The result is empty if
    /// writes are not tracked. It includes the pages in [`Self::write_log`].
    #[must_use]
    pub fn take_written_pages(&self) -> Vec<WrittenRange> {
        let by_others = self.write_log().map(SharedWriteLog::take);
        let regions = self.shared.regions.iter();
        regions
            .filter_map(|region| {
                let mut pages = region.written.get()?.take();
                if let Some(by_others) = &by_others {
                    by_others.add_to(region.range, &mut pages);
                }
                Some(WrittenRange {
                    range: region.range,
                    pages,
                })
            })
            .collect()
    }

    /// Zeroes the whole memory, and returns it to the host unless its pages are reserved. If writes
    /// are tracked, all pages count as written.
    ///
    /// # Errors
    ///
    /// Fails if the backing file does not support holes. The memory may be partially zeroed then.
    pub fn clear(&self) -> Result<(), MemoryError> {
        for region in &self.shared.regions {
            let size = region.range.size;
            let present = self.shared.present.get();
            region
                .mapping
                .clear(present)
                .map_err(|source| MemoryError::Host {
                    action: "clear",
                    size,
                    source,
                })?;
            if let Some(written) = region.written.get() {
                written.mark(0, size);
            }
        }
        Ok(())
    }

    /// Returns the whole pages of a range that the guest does not use to the host, on a best-effort
    /// basis. The guest may use them again at any time, and must expect any content.
    ///
    /// The pages do not count as written, because a snapshot may contain any content for them too.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the range is not entirely in RAM.
    pub fn forget(&self, range: RamRange) -> Result<(), MemoryError> {
        self.access(range.start, range.size, |region, offset| {
            region.mapping.forget(offset, range.size.as_usize())
        })
    }

    /// Allocates the memory of a range now instead of at its first use. The content does not
    /// change.
    ///
    /// # Errors
    ///
    /// Fails if the range is not entirely in RAM, or if the host has too little memory.
    pub fn touch(&self, range: RamRange) -> Result<(), MemoryError> {
        self.access(range.start, range.size, |region, offset| {
            region.mapping.touch(offset, range.size.as_usize())
        })?
        .map_err(|source| MemoryError::Host {
            action: "allocate",
            size: range.size,
            source,
        })
    }

    /// Maps the pages of a range now instead of at the first read, on a best-effort basis.
    ///
    /// # Errors
    ///
    /// Fails if the range is not entirely in RAM.
    pub fn map_to_read(&self, range: RamRange) -> Result<(), MemoryError> {
        self.access(range.start, range.size, |region, offset| {
            region.mapping.map_to_read(offset, range.size.as_usize())
        })
    }

    /// Copies bytes from guest memory, including attached files.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the range is not entirely in RAM or in a file.
    pub fn read_bytes(&self, address: GuestAddress, bytes: &mut [u8]) -> Result<(), MemoryError> {
        let size = ByteSize::from_usize(bytes.len());
        let place = self.place_of_data(address, size, FileAccess::ReadOnly)?;
        let read = place.mapping().read(place.offset, bytes);
        read.ok_or(MemoryError::OutOfBounds { address, size })
    }

    /// Copies bytes to guest memory, including attached files that the guest can write.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the range is not entirely in RAM or in such a file.
    pub fn write_bytes(&self, address: GuestAddress, bytes: &[u8]) -> Result<(), MemoryError> {
        let size = ByteSize::from_usize(bytes.len());
        let place = self.place_of_data(address, size, FileAccess::ReadWrite)?;
        let written = place.mapping().write(place.offset, bytes);
        written.ok_or(MemoryError::OutOfBounds { address, size })?;
        place.mark_written(size);
        Ok(())
    }

    /// Copies instructions to guest memory, and makes them visible to processors that have already
    /// executed the previous instructions there.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the range is not entirely in RAM.
    pub fn write_instructions(
        &self,
        address: GuestAddress,
        bytes: &[u8],
    ) -> Result<(), MemoryError> {
        let size = ByteSize::from_usize(bytes.len());
        let place = self.place_of_data(address, size, FileAccess::ReadWrite)?;
        let written = place.mapping().write_instructions(place.offset, bytes);
        written.ok_or(MemoryError::OutOfBounds { address, size })?;
        place.mark_written(size);
        Ok(())
    }

    /// Reads `size` from `position` of a file into guest memory.
    ///
    /// # Errors
    ///
    /// Fails if the range is not entirely in RAM, or if the file is unreadable or too short.
    pub fn read_from_file(
        &self,
        address: GuestAddress,
        size: ByteSize,
        file: &File,
        position: u64,
    ) -> Result<(), MemoryError> {
        self.access(address, size, |region, offset| {
            let read = region
                .mapping
                .read_from_file(offset, size.as_usize(), file, position)?;
            region.mark_written(offset, size);
            Some(read)
        })?
        .map_err(|source| MemoryError::File {
            address,
            size,
            source,
        })
    }

    /// Copies a value from guest memory. Any bytes are a valid `T`, so the caller must still
    /// validate the value.
    ///
    /// # Errors
    ///
    /// Fails if the value is not entirely in RAM.
    pub fn read<T: FromBytes + IntoBytes>(&self, address: GuestAddress) -> Result<T, MemoryError> {
        let mut value = T::new_zeroed();
        self.read_bytes(address, value.as_mut_bytes())?;
        Ok(value)
    }

    /// Copies a value to guest memory.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the value is not entirely in RAM.
    pub fn write<T: IntoBytes + Immutable>(
        &self,
        address: GuestAddress,
        value: &T,
    ) -> Result<(), MemoryError> {
        self.write_bytes(address, value.as_bytes())
    }

    /// Loads a number with acquire ordering, for example a ring index that the guest writes after
    /// its other data.
    ///
    /// # Errors
    ///
    /// Fails if the number is not in RAM, or if its address is odd.
    pub fn load_acquire(&self, address: GuestAddress) -> Result<u16, MemoryError> {
        check_u16_alignment(address)?;
        self.access(address, U16, |region, offset| {
            region.mapping.load_acquire(offset)
        })
    }

    /// Stores a number with release ordering. A guest that sees the number also sees all previous
    /// writes.
    ///
    /// # Errors
    ///
    /// Fails if the number is not in RAM, or if its address is odd.
    pub fn store_release(&self, address: GuestAddress, value: u16) -> Result<(), MemoryError> {
        check_u16_alignment(address)?;
        self.access(address, U16, |region, offset| {
            region.mapping.store_release(offset, value)?;
            region.mark_written(offset, U16);
            Some(())
        })
    }

    /// Validates a range of RAM that a system call will read, and returns its location. The data of
    /// a device request can also be in an attached file, which only [`IoBuffers`](crate::IoBuffers)
    /// supports.
    ///
    /// # Errors
    ///
    /// Fails if the range is not entirely in RAM.
    pub fn host_range(
        &self,
        address: GuestAddress,
        size: ByteSize,
    ) -> Result<HostRange<'_>, MemoryError> {
        self.access(address, size, |region, offset| {
            HostRange::new(&region.mapping, offset, size)
        })
    }

    /// Validates a range of RAM that a system call will write, and returns its location. The pages
    /// are marked as written when the result is dropped, so it must be kept until the system call
    /// has completed.
    ///
    /// # Errors
    ///
    /// Fails if the range is not entirely in RAM.
    pub(crate) fn writable_host_range(
        &self,
        address: GuestAddress,
        size: ByteSize,
    ) -> Result<WritableHostRange<'_>, MemoryError> {
        self.access(address, size, |region, offset| {
            let range = HostRange::new(&region.mapping, offset, size)?;
            Some(WritableHostRange::new(range, offset, &region.written))
        })
    }

    /// Calls `access` with the region of an address and the offset in this region. `access` returns
    /// `None` if the region ends too early. It is not called for unplugged memory.
    fn access<'a, T>(
        &'a self,
        address: GuestAddress,
        size: ByteSize,
        access: impl FnOnce(&'a Region, usize) -> Option<T>,
    ) -> Result<T, MemoryError> {
        self.access_any(address, size, |region, offset| {
            let is_there = region.has(offset, size);
            is_there.then(|| access(region, offset)).flatten()
        })
    }

    /// Like [`Self::access`], but includes unplugged memory. Regions never touch, so no range spans
    /// two of them.
    fn access_any<'a, T>(
        &'a self,
        address: GuestAddress,
        size: ByteSize,
        access: impl FnOnce(&'a Region, usize) -> Option<T>,
    ) -> Result<T, MemoryError> {
        self.find(address)
            .and_then(|(region, offset)| access(region, offset))
            .ok_or_else(|| MemoryError::OutOfBounds { address, size })
    }

    /// Returns the region of an address and the offset in this region. The address may also be the
    /// end of the region, for an empty range.
    fn find(&self, address: GuestAddress) -> Option<(&Region, usize)> {
        // Most guests have one to three regions, for which a binary search is slower.
        self.shared.regions.iter().find_map(|region| {
            let offset = address.checked_offset_from(region.range.start)?;
            (offset <= region.range.size).then(|| (region, offset.as_usize()))
        })
    }
}

/// The size and the alignment of atomically accessed numbers.
const U16: ByteSize = ByteSize::from_bytes(2);

/// Checks the alignment of the address of a 16-bit atomic number. Regions are page-aligned in the
/// guest and in Kiln, so the alignment of an address is the same in both.
fn check_u16_alignment(address: GuestAddress) -> Result<(), MemoryError> {
    if address.is_aligned_to(U16) {
        Ok(())
    } else {
        Err(MemoryError::Misaligned {
            address,
            alignment: U16,
        })
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(target_os = "linux")]
#[cfg(test)]
mod tests;
