//! Files that the guest accesses as memory, in addition to its RAM.
//!
//! An attached file is not RAM: a snapshot does not contain it, and the guest cannot return its
//! pages. Virtqueues cannot be in it. However, a program of the guest can map a file on a pmem
//! device, and then use this mapping as the buffer of a disk request without a copy. The
//! descriptors of the request contain addresses in the attached file. All accesses for the data of
//! a request therefore support attached files.

use std::fs::File;
use std::io;
use std::sync::OnceLock;

use kiln_units::{ByteSize, GuestAddress};

use super::file_sizes::FileUse;
use super::{GuestMemory, Region};
use crate::host_range::HostRange;
use crate::layout::range_after;
use crate::mapping::Mapping;
use crate::{MemoryError, RamRange};

/// The access of the guest to an attached file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileAccess {
    /// Reads only.
    ReadOnly,
    /// Reads and writes. The file contains the writes immediately, and its storage after a sync.
    ReadWrite,
}

/// A file to attach to guest memory.
#[derive(Clone, Copy, Debug)]
pub struct FileToAttach<'file> {
    /// The file, which must be open for this access.
    pub file: &'file File,
    /// The size of the file. A writable file has whole units of
    /// [`GuestMemory::ATTACHED_FILE_UNIT`].
    pub size: ByteSize,
    /// The access of the guest.
    pub access: FileAccess,
}

/// A file in guest memory.
#[derive(Debug)]
pub(super) struct AttachedFile {
    /// The guest addresses and the mapping. Writes to it are not tracked.
    region: Region,
    /// The access of the guest.
    access: FileAccess,
}

impl GuestMemory {
    /// The unit of the size of an attached file in guest memory: 2 MiB. Linux manages memory of
    /// devices in such units.
    pub const ATTACHED_FILE_UNIT: ByteSize = ByteSize::from_mib(2);

    /// Maps files at the guest addresses behind RAM and the hotplug range. A read-only file is
    /// followed by zeros up to the next unit. The addresses depend only on the layout of the memory
    /// and on the sizes of the files.
    ///
    /// This method must be called at most once, and before the hypervisor receives the files.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot map a file, if the address space is exhausted, if the size of a
    /// writable file is not a multiple of the unit, or if the memory already has files.
    pub fn attach_files(&self, files: &[FileToAttach<'_>]) -> Result<(), MemoryError> {
        let mut attached: Vec<AttachedFile> = Vec::with_capacity(files.len());
        let mut previous = self.shared.regions.last().map(|region| region.range);
        for FileToAttach { file, size, access } in files {
            let refused = |source: io::Error| MemoryError::Host {
                action: "map a file into",
                size: *size,
                source,
            };
            let too_large = || refused(io::ErrorKind::OutOfMemory.into());
            let range = previous.and_then(|previous| range_after(previous, *size));
            let range = range.ok_or_else(too_large)?;
            let mapping = Mapping::of_attached_file(file, *size, range.size, *access);
            let sizes = &self.shared.sizes;
            sizes.record(file, FileUse::Attached).map_err(refused)?;
            attached.push(AttachedFile {
                region: Region {
                    range,
                    mapping: mapping.map_err(refused)?,
                    written: OnceLock::new(),
                    plugged: None,
                },
                access: *access,
            });
            previous = Some(range);
        }
        self.shared.files.set(attached).map_err(|_| {
            let problem = "guest memory already has files";
            MemoryError::Host {
                action: "map more files into",
                size: ByteSize::ZERO,
                source: io::Error::new(io::ErrorKind::AlreadyExists, problem),
            }
        })
    }

    /// Returns the guest addresses of the attached files, in ascending order.
    pub fn attached_files(&self) -> impl Iterator<Item = (RamRange, FileAccess)> {
        let files = self.files().iter();
        files.map(|file| (file.region.range, file.access))
    }

    /// Returns all RAM and all attached files with their mappings, in ascending address order. The
    /// last region of RAM may be partially plugged ([`Self::plug`]).
    pub fn regions_with_files(&self) -> impl Iterator<Item = (RamRange, HostRange<'_>)> {
        let files = self.files().iter().filter_map(|file| {
            let range = file.region.range;
            Some((range, HostRange::new(&file.region.mapping, 0, range.size)?))
        });
        self.regions().chain(files)
    }

    /// Returns the attached files.
    pub(super) fn files(&self) -> &[AttachedFile] {
        self.shared.files.get().map_or_default(Vec::as_slice)
    }

    /// Like [`Self::access`], but includes the attached files that the guest itself can access in
    /// this way.
    pub(super) fn access_data<'a, T>(
        &'a self,
        address: GuestAddress,
        size: ByteSize,
        wanted: FileAccess,
        access: impl FnOnce(&'a Region, usize) -> Option<T>,
    ) -> Result<T, MemoryError> {
        let outside = || MemoryError::OutOfBounds { address, size };
        // Most addresses are in RAM.
        if let Some((region, offset)) = self.find(address) {
            let is_there = region.has(offset, size);
            let result = is_there.then(|| access(region, offset)).flatten();
            return result.ok_or_else(outside);
        }
        let mut files = self.files().iter();
        let file = files.find(|file| file.region.range.contains(address));
        let file = file.ok_or_else(outside)?;
        if wanted == FileAccess::ReadWrite && file.access == FileAccess::ReadOnly {
            return Err(outside());
        }
        let offset = address.checked_offset_from(file.region.range.start);
        let offset = offset.ok_or_else(outside)?.as_usize();
        access(&file.region, offset).ok_or_else(outside)
    }
}

impl AttachedFile {
    /// Returns the mapping.
    pub(super) fn mapping(&self) -> &Mapping {
        &self.region.mapping
    }
}
