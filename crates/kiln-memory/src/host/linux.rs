//! The operations of Linux.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::ptr::NonNull;

use kiln_units::ByteSize;
use rustix::fs::{FsWord, MemfdFlags, SealFlags, fcntl_add_seals, fstatfs, memfd_create};
use rustix::mm::{Advice, MapFlags, ProtFlags, madvise, mmap};
use rustix::system::sysinfo;

use super::PageAdvice;
use crate::ReservedPageSize;
use crate::mapping::Pages;

/// The page size of the host, and therefore the granularity of mappings.
pub(crate) const PAGE_SIZE: usize = 4096;

/// The types of network file systems and of FUSE in `statfs`.
const REMOTE: [FsWord; 6] = [
    0x6969,      // NFS
    0xff53_4d42, // CIFS
    0xfe53_4d42, // SMB2
    0x00c3_6400, // Ceph
    0x0102_1997, // 9P
    0x6573_5546, // FUSE
];

/// Gives advice on `length` bytes from `start`.
///
/// # Safety
///
/// The conditions are those of [`super::advise`].
pub(super) unsafe fn advise(
    start: *mut c_void,
    length: usize,
    advice: PageAdvice,
) -> rustix::io::Result<()> {
    let advice = match advice {
        PageAdvice::Discard | PageAdvice::Clear => Advice::LinuxDontNeed,
        PageAdvice::RemoveFromFile => Advice::LinuxRemove,
        PageAdvice::ExcludeFromCoreDumps => Advice::LinuxDontDump,
        PageAdvice::ExcludeFromForks => Advice::LinuxDontFork,
        PageAdvice::IncludeInForks => Advice::LinuxDoFork,
        PageAdvice::PreferHugePages => Advice::LinuxHugepage,
        PageAdvice::RequireSmallPages => Advice::LinuxNoHugepage,
        PageAdvice::MapToRead => Advice::LinuxPopulateRead,
        PageAdvice::Allocate => Advice::LinuxPopulateWrite,
    };
    // SAFETY: the caller guarantees the conditions.
    unsafe { madvise(start, length, advice) }
}

/// Creates a memfd with a sealed size, so that no process with access to it can cause a fault in
/// another.
pub(crate) fn create_memory_file(name: &str, size: ByteSize, pages: Pages) -> io::Result<File> {
    let pages = match pages {
        Pages::Transparent | Pages::Small => MemfdFlags::empty(),
        Pages::Reserved(ReservedPageSize::TwoMebibytes) => {
            MemfdFlags::HUGETLB | MemfdFlags::HUGE_2MB
        }
        Pages::Reserved(ReservedPageSize::OneGibibyte) => {
            MemfdFlags::HUGETLB | MemfdFlags::HUGE_1GB
        }
    };
    let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | pages;
    let file = File::from(memfd_create(name, flags)?);
    file.set_len(size.as_u64())?;
    fcntl_add_seals(&file, SealFlags::GROW | SealFlags::SHRINK)?;
    Ok(file)
}

/// Returns the flags of `mmap` for private memory from the reserved huge pages of this size.
#[expect(clippy::unnecessary_wraps, reason = "other systems have no such pages")]
pub(crate) fn flags_for_reserved_pages(size: ReservedPageSize) -> io::Result<MapFlags> {
    let size = match size {
        ReservedPageSize::TwoMebibytes => MapFlags::HUGE_2MB,
        ReservedPageSize::OneGibibyte => MapFlags::HUGE_1GB,
    };
    Ok(MapFlags::HUGETLB | size)
}

/// Returns whether the file is on a network file system or on FUSE. A request for the size of such
/// a file can block for as long as their server does not respond.
pub(crate) fn is_remote(file: &File) -> io::Result<bool> {
    Ok(REMOTE.contains(&fstatfs(file)?.f_type))
}

/// The bit of a page in the result of `mincore` that has content outside the memory. Linux has no
/// such bit.
pub(crate) const PAGED_OUT: u8 = 0;

/// How a file is mapped that the guest only reads.
pub(crate) const READ_ONLY_FILE: MapFlags = MapFlags::SHARED;

/// Whether [`file_ranges`] knows the pages of files.
pub(crate) const KNOWS_FILE_RANGES: bool = false;

/// Whether the guest sees new memory that replaces a part of a mapping. KVM follows the mapping.
pub(crate) const GUEST_SEES_REPLACED_MEMORY: bool = true;

/// Whether freed private pages keep their content until the host needs memory.
pub(crate) const KEEPS_FREED_CONTENT: bool = false;

/// Returns whether the host provides a page with this state from `mincore`. In a private mapping of
/// a file, this includes pages that are only in the page cache.
pub(crate) const fn has_private_content(state: u8) -> bool {
    state & 1 != 0
}

/// Returns whether `mincore` reports a page in swap space like an unused one, which is so if the
/// host has swap space.
pub(crate) fn hides_swapped_pages() -> bool {
    sysinfo().totalswap > 0
}

/// A file whose parts can be mapped as private memory.
#[derive(Debug)]
pub(crate) struct MappableFile<'file>(&'file File);

impl<'file> MappableFile<'file> {
    /// Prepares the file, of which the first `_size` bytes can be mapped.
    #[expect(clippy::unnecessary_wraps, reason = "the call can fail on macOS")]
    pub(crate) fn new(file: &'file File, _size: u64) -> io::Result<Self> {
        Ok(Self(file))
    }

    /// Replaces the mapping of `length` bytes from `start` by the content of the file from
    /// `position`. The first write to a page copies it.
    ///
    /// # Safety
    ///
    /// The caller must own the range, and no code may rely on its content.
    pub(crate) unsafe fn map(
        &self,
        start: NonNull<u8>,
        length: usize,
        position: u64,
    ) -> io::Result<()> {
        let protection = ProtFlags::READ | ProtFlags::WRITE;
        let flags = MapFlags::FIXED | MapFlags::NORESERVE | MapFlags::PRIVATE;
        let address = start.as_ptr().cast();
        // SAFETY: the caller owns the range. It is readable and writable before and after the call.
        unsafe { mmap(address, length, protection, flags, self.0, position) }?;
        Ok(())
    }
}

/// Whether [`frozen_copy`] can return a copy.
pub(crate) const HAS_FROZEN_COPIES: bool = false;

/// Returns `None`, because Linux has no copy-on-write copy within a process.
#[expect(clippy::unnecessary_wraps, reason = "the call can fail on macOS")]
pub(crate) fn frozen_copy(_start: NonNull<u8>, _length: usize) -> io::Result<Option<NonNull<u8>>> {
    Ok(None)
}

/// Returns `None`, because the parts of files are unknown.
pub(crate) fn file_ranges(_range: &Range<usize>) -> Option<Vec<Range<usize>>> {
    None
}
