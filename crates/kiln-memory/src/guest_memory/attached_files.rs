//! Files that the guest accesses as memory, in addition to its RAM.
//!
//! An attached file is not RAM: a snapshot does not contain it, and the guest cannot return its
//! pages. Virtqueues cannot be in it. However, a program of the guest can map a file on a pmem
//! device, and then use this mapping as the buffer of a disk request without a copy. The
//! descriptors of the request contain addresses in the attached file. All accesses for the data of
//! a request therefore support attached files.
//!
//! Files can be attached and detached while the guest runs. A device can still transfer data to or
//! from a file at this time. Each user of a mapping therefore owns an [`AttachedFile`], and the
//! last one unmaps the file.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd, RawFd};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use kiln_units::{ByteSize, GuestAddress};

use super::file_sizes::SizedFile;
use super::{GuestMemory, Region};
use crate::host_range::HostRange;
use crate::layout::{free_range, range_at};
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
    /// The guest address, if the guest already knows it. By default, the file receives the first
    /// free range behind RAM and the hotplug range.
    pub start: Option<GuestAddress>,
}

/// A file in guest memory. Clones refer to the same mapping, which exists for as long as one of
/// them.
#[derive(Clone, Debug)]
pub struct AttachedFile(Arc<Attachment>);

/// The shared state of the clones of an [`AttachedFile`].
#[derive(Debug)]
struct Attachment {
    /// The guest addresses.
    range: RamRange,
    /// The mapping. Writes to it are not tracked.
    mapping: Mapping,
    /// The access of the guest.
    access: FileAccess,
    /// The file, if other processes can receive it.
    file: Option<File>,
    /// The size of the file at the time of the mapping, if it can be compared later.
    size: Option<SizedFile>,
    /// The event to signal when the file is lost. This value keeps the event open for as long as
    /// the mapping refers to it.
    signal: Mutex<Option<Arc<OwnedFd>>>,
}

/// The files that are attached now. The list is created with the first file, so that a guest
/// without files needs no lock.
#[derive(Debug, Default)]
pub(super) struct AttachedFiles(OnceLock<RwLock<Vec<AttachedFile>>>);

impl AttachedFile {
    /// Maps a file at these guest addresses. `is_shared` states whether other processes can receive
    /// the RAM.
    fn map(file: &FileToAttach<'_>, range: RamRange, is_shared: bool) -> io::Result<Self> {
        let FileToAttach {
            file, size, access, ..
        } = *file;
        let is_passed = is_shared && access == FileAccess::ReadWrite;
        Ok(Self(Arc::new(Attachment {
            range,
            mapping: Mapping::of_attached_file(file, size, range.size, access)?,
            access,
            file: is_passed.then(|| file.try_clone()).transpose()?,
            size: SizedFile::new(file)?,
            signal: Mutex::default(),
        })))
    }

    /// Returns the guest addresses.
    #[must_use]
    pub fn range(&self) -> RamRange {
        self.0.range
    }

    /// Returns the access of the guest.
    #[must_use]
    pub fn access(&self) -> FileAccess {
        self.0.access
    }

    /// Returns the file for other processes that access the guest memory. There is none if they
    /// cannot receive the RAM either, or if the guest only reads the file: such processes map all
    /// memory for writes, which a read-only file does not permit.
    #[must_use]
    pub fn shared_file(&self) -> Option<&File> {
        self.0.file.as_ref()
    }

    /// Returns the location of the whole file in this process.
    ///
    /// # Errors
    ///
    /// Fails if the mapping is smaller than the range, which [`GuestMemory::attach_files`]
    /// prevents.
    pub fn host_range(&self) -> Result<HostRange<'_>, MemoryError> {
        let RamRange { start, size } = self.0.range;
        let outside = MemoryError::OutOfBounds {
            address: start,
            size,
        };
        HostRange::new(&self.0.mapping, 0, size).ok_or(outside)
    }

    /// Returns whether both refer to the same mapping.
    #[must_use]
    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Returns the number of users of the mapping, including this one.
    #[cfg(target_os = "linux")]
    #[cfg(test)]
    pub(super) fn user_count(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    /// Sets the event to signal when the file is lost.
    pub(super) fn signal_loss_to(&self, signal: &Arc<OwnedFd>) {
        let kept = self.0.signal.lock();
        // Every update is a single assignment, so the value is valid even after a panic.
        let mut kept = kept.unwrap_or_else(PoisonError::into_inner);
        self.0.mapping.signal_losses_to(signal.as_fd());
        *kept = Some(Arc::clone(signal));
    }

    /// Checks that all previous reads returned the content of the file.
    pub(crate) fn check_content(&self) -> Result<(), MemoryError> {
        if self.0.mapping.has_lost_pages() {
            return Err(MemoryError::Lost {
                cause: Arc::new(MemoryError::AttachedFileLost),
            });
        }
        Ok(())
    }

    /// Returns the mapping.
    pub(super) fn mapping(&self) -> &Mapping {
        &self.0.mapping
    }

    /// Returns the size of the file at the time of the mapping.
    pub(super) fn size(&self) -> Option<&SizedFile> {
        self.0.size.as_ref()
    }
}

impl AttachedFiles {
    /// Calls a function with the list.
    pub(super) fn with<T>(&self, read: impl FnOnce(&[AttachedFile]) -> T) -> T {
        let Some(files) = self.0.get() else {
            return read(&[]);
        };
        // Every change is a single operation, so the list is valid even after a panic.
        read(&files.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Changes the list.
    fn change<T>(&self, change: impl FnOnce(&mut Vec<AttachedFile>) -> T) -> T {
        let files = self.0.get_or_init(RwLock::default);
        change(&mut files.write().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The location of data in guest memory.
pub(crate) struct Place<'memory> {
    /// The memory.
    memory: PlaceMemory<'memory>,
    /// The offset in its mapping.
    pub(crate) offset: usize,
}

/// The memory that contains a [`Place`].
enum PlaceMemory<'memory> {
    /// A region of RAM.
    Ram(&'memory Region),
    /// An attached file, which stays mapped during the access.
    File(AttachedFile),
}

impl Place<'_> {
    /// Returns the mapping.
    pub(crate) fn mapping(&self) -> &Mapping {
        match &self.memory {
            PlaceMemory::Ram(region) => &region.mapping,
            PlaceMemory::File(file) => file.mapping(),
        }
    }

    /// Marks bytes at this place as written, if they are RAM and writes are tracked.
    pub(super) fn mark_written(&self, size: ByteSize) {
        if let PlaceMemory::Ram(region) = &self.memory {
            region.mark_written(self.offset, size);
        }
    }

    /// Returns the attached file, unless the place is in RAM.
    pub(crate) fn into_file(self) -> Option<AttachedFile> {
        match self.memory {
            PlaceMemory::Ram(_) => None,
            PlaceMemory::File(file) => Some(file),
        }
    }
}

impl GuestMemory {
    /// The unit of the size of an attached file in guest memory: 2 MiB. Linux manages memory of
    /// devices in such units.
    pub const ATTACHED_FILE_UNIT: ByteSize = ByteSize::from_mib(2);

    /// Maps files at guest addresses behind RAM and the hotplug range. A read-only file is followed
    /// by zeros up to the next unit. Without earlier files, the addresses depend only on the layout
    /// of the memory and on the sizes of the files.
    ///
    /// The guest can access the files after the hypervisor has received them.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the host cannot map a file, if the address space is exhausted, if
    /// the size of a writable file is not a multiple of the unit, or if a requested address is
    /// invalid or in use.
    pub fn attach_files(
        &self,
        files: &[FileToAttach<'_>],
    ) -> Result<Vec<AttachedFile>, MemoryError> {
        let mut attached: Vec<AttachedFile> = Vec::with_capacity(files.len());
        let mut used = self.files().with(ranges);
        for file in files {
            let refused = |source: io::Error| MemoryError::Host {
                action: "map a file into",
                size: file.size,
                source,
            };
            let ram = self.shared.regions.last().map(|region| region.range);
            let range = ram.and_then(|ram| match file.start {
                Some(start) => range_at(ram, &used, start, file.size),
                None => free_range(ram, &used, file.size),
            });
            let range = range.ok_or_else(|| {
                let kind = match file.start {
                    Some(_) => io::ErrorKind::AddrNotAvailable,
                    None => io::ErrorKind::OutOfMemory,
                };
                refused(kind.into())
            })?;
            let file = AttachedFile::map(file, range, self.file().is_some()).map_err(refused)?;
            used.push(range);
            attached.push(file);
        }
        if let Some(signal) = self.loss_signal() {
            for file in &attached {
                file.signal_loss_to(&signal);
            }
        }
        if !attached.is_empty() {
            self.files()
                .change(|files| files.extend(attached.iter().cloned()));
        }
        Ok(attached)
    }

    /// Removes a file from the guest addresses. Its mapping remains until the last [`AttachedFile`]
    /// is dropped, because devices can still access it. The caller must also remove the file from
    /// the hypervisor.
    pub fn detach_file(&self, file: &AttachedFile) {
        self.files()
            .change(|files| files.retain(|attached| !attached.is_same(file)));
    }

    /// Returns whether files are attached now.
    #[must_use]
    pub fn has_attached_files(&self) -> bool {
        self.files().with(|files| !files.is_empty())
    }

    /// Returns the attached files, in the order of their attachment.
    #[must_use]
    pub fn attached_files(&self) -> Vec<AttachedFile> {
        self.files().with(<[_]>::to_vec)
    }

    /// Returns the list of attached files.
    pub(super) fn files(&self) -> &AttachedFiles {
        &self.shared.files
    }

    /// Returns the descriptors that belong to the attached files.
    pub(super) fn descriptors_of_files(&self) -> Vec<RawFd> {
        self.files().with(|files| {
            let sizes = files.iter().filter_map(AttachedFile::size);
            sizes.map(SizedFile::descriptor).collect()
        })
    }

    /// Finds data in RAM and in the attached files that the guest itself can access in this way.
    /// The caller must still check that the end of the data is in the mapping.
    pub(crate) fn place_of_data(
        &self,
        address: GuestAddress,
        size: ByteSize,
        wanted: FileAccess,
    ) -> Result<Place<'_>, MemoryError> {
        let outside = || MemoryError::OutOfBounds { address, size };
        // Most addresses are in RAM.
        if let Some((region, offset)) = self.find(address) {
            let place = Place {
                memory: PlaceMemory::Ram(region),
                offset,
            };
            return region
                .has(offset, size)
                .then_some(place)
                .ok_or_else(outside);
        }
        let file = self.files().with(|files| {
            let mut files = files.iter();
            files.find(|file| file.range().contains(address)).cloned()
        });
        let file = file.filter(|file| {
            wanted == FileAccess::ReadOnly || file.access() == FileAccess::ReadWrite
        });
        let file = file.ok_or_else(outside)?;
        let offset = address.checked_offset_from(file.range().start);
        Ok(Place {
            offset: offset.ok_or_else(outside)?.as_usize(),
            memory: PlaceMemory::File(file),
        })
    }
}

/// Returns the guest addresses of files.
fn ranges(files: &[AttachedFile]) -> Vec<RamRange> {
    files.iter().map(AttachedFile::range).collect()
}
