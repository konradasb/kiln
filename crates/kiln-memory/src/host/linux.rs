//! The operations of Linux.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::ptr::NonNull;

use kiln_units::ByteSize;
use rustix::fs::{FsWord, MemfdFlags, SealFlags, fcntl_add_seals, fstatfs, memfd_create};
use rustix::mm::{Advice, MapFlags, madvise};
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

/// Returns whether `mincore` reports a page in swap space like an unused one, which is so if the
/// host has swap space.
pub(crate) fn hides_swapped_pages() -> bool {
    sysinfo().totalswap > 0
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
