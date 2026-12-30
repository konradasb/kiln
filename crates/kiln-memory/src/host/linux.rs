//! The operations of Linux.

use std::ffi::c_void;
use std::fs::File;
use std::io;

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

/// Returns whether the host has swap space.
pub(crate) fn has_swap_space() -> bool {
    sysinfo().totalswap > 0
}
