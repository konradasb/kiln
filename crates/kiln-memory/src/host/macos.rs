//! The operations of macOS on Apple silicon.
//!
//! macOS has no huge pages that a program can request. A request for them returns an error.

mod address_space;
mod mappable_file;

use std::ffi::{c_int, c_void};
use std::fs::File;
use std::io;
use std::process;
use std::sync::atomic::{AtomicU32, Ordering};

use kiln_units::ByteSize;
use rustix::fs::{Mode, fstatfs};
use rustix::io::Errno;
use rustix::mm::MapFlags;
use rustix::shm;

use super::PageAdvice;
use crate::ReservedPageSize;
use crate::mapping::Pages;
pub(crate) use address_space::{file_ranges, frozen_copy, map_copy, right_to_copy};
pub(crate) use mappable_file::MappableFile;

/// The page size of the host, and therefore the granularity of mappings.
pub(crate) const PAGE_SIZE: usize = 16384;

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
    let of_pages = |advice| {
        // SAFETY: the caller guarantees the conditions.
        successful(unsafe { libc::madvise(start, length, advice) })
    };
    let of_forks = |inheritance| {
        // SAFETY: this only affects later processes. The caller owns the range.
        successful(unsafe { libc::minherit(start, length, inheritance) })
    };
    match advice {
        PageAdvice::Discard => {
            // macOS frees only pages in the page table of this process. It ignores those that only
            // the guest has used, without an error.
            of_pages(libc::MADV_WILLNEED)?;
            // Unlike `MADV_FREE`, this reduces the reported memory of the process at once. macOS
            // refuses it for some shared pages.
            of_pages(libc::MADV_FREE_REUSABLE).or_else(|_| of_pages(libc::MADV_FREE))
        }
        PageAdvice::Clear => of_pages(libc::MADV_ZERO),
        PageAdvice::MapToRead => of_pages(libc::MADV_WILLNEED),
        PageAdvice::ExcludeFromForks => of_forks(libc::VM_INHERIT_NONE),
        PageAdvice::IncludeInForks => of_forks(libc::VM_INHERIT_COPY),
        // macOS cannot exclude a part of a process. Its default limit for core dumps is zero.
        PageAdvice::ExcludeFromCoreDumps => Ok(()),
        // macOS cannot free pages of a shared memory object that remains in use.
        PageAdvice::RemoveFromFile => Err(Errno::NOTSUP),
        PageAdvice::PreferHugePages | PageAdvice::RequireSmallPages | PageAdvice::Allocate => {
            Err(Errno::INVAL)
        }
    }
}

/// Converts the result of a system call.
fn successful(result: c_int) -> rustix::io::Result<()> {
    if result == 0 {
        return Ok(());
    }
    Err(Errno::from_io_error(&io::Error::last_os_error()).unwrap_or(Errno::INVAL))
}

/// The number of names for shared memory objects that this process has used.
static OBJECT_COUNT: AtomicU32 = AtomicU32::new(0);

/// Creates a shared memory object, and removes its name at once. macOS cannot seal its size, but
/// allows only the first change of it. The object cannot be read or written like a file.
///
/// macOS limits the name to 31 bytes, so it does not contain `_name`.
pub(crate) fn create_memory_file(_name: &str, size: ByteSize, pages: Pages) -> io::Result<File> {
    if let Pages::Reserved(_) = pages {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let flags = shm::OFlags::RDWR | shm::OFlags::CREATE | shm::OFlags::EXCL;
    let (name, file) = loop {
        let name = object_name(OBJECT_COUNT.fetch_add(1, Ordering::Relaxed));
        match shm::open(&name, flags, Mode::RUSR | Mode::WUSR) {
            Ok(file) => break (name, File::from(file)),
            // An earlier process with the same ID was killed before it could remove the name.
            Err(Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    };
    shm::unlink(&name)?;
    file.set_len(size.as_u64())?;
    Ok(file)
}

/// Returns the name of the shared memory object with this number.
fn object_name(number: u32) -> String {
    format!("/kiln-{}-{number}", process::id())
}

/// Fails, because macOS has no pool of huge pages.
pub(crate) fn flags_for_reserved_pages(_size: ReservedPageSize) -> io::Result<MapFlags> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Returns whether the file is on a network file system. A request for the size of such a file can
/// block for as long as the server does not respond.
pub(crate) fn is_remote(file: &File) -> io::Result<bool> {
    /// The flag `MNT_LOCAL` of a file system whose data is on this host.
    const IS_LOCAL: u32 = 0x1000;
    Ok(fstatfs(file)?.f_flags & IS_LOCAL == 0)
}

/// The bit of a page in the result of `mincore` that has content outside the memory: compressed, or
/// in swap space.
pub(crate) const PAGED_OUT: u8 = 0x20;

/// How a file is mapped that the guest only reads. Hypervisor.framework refuses mappings that can
/// never become writable, such as a shared one of a file that is open for reading only.
pub(crate) const READ_ONLY_FILE: MapFlags = MapFlags::PRIVATE;

/// Whether [`file_ranges`] knows the pages of files.
pub(crate) const KNOWS_FILE_RANGES: bool = true;

/// Whether the guest sees new memory that replaces a part of a mapping. Hypervisor.framework keeps
/// the previous memory for the guest.
pub(crate) const GUEST_SEES_REPLACED_MEMORY: bool = false;

/// Whether [`frozen_copy`] can return a copy.
pub(crate) const HAS_FROZEN_COPIES: bool = true;

/// Whether freed private pages keep their content until the host needs memory.
pub(crate) const KEEPS_FREED_CONTENT: bool = true;

/// Returns whether a page with this state from `mincore` has content that only this mapping needs.
/// This excludes pages of a file without a change, and freed pages until the next write.
pub(crate) const fn has_private_content(state: u8) -> bool {
    /// The page is not in the page cache of a file.
    const IS_ANONYMOUS: u8 = 0x80;
    /// The page has been written, through this mapping or another one.
    const IS_MODIFIED: u8 = 0x04 | 0x10;
    state & IS_ANONYMOUS != 0 && state & (IS_MODIFIED | PAGED_OUT) != 0
}

/// Returns whether `mincore` reports a page in swap space like an unused one. macOS has
/// [`PAGED_OUT`] for such pages.
pub(crate) fn hides_swapped_pages() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use kiln_units::GuestAddress;

    use crate::{Backing, GuestMemory, RamRange};

    use super::*;

    /// Returns 1 MiB of guest memory.
    fn memory(backing: Backing) -> (GuestMemory, RamRange) {
        let range = RamRange {
            start: GuestAddress::new(1 << 32),
            size: ByteSize::from_mib(1),
        };
        (GuestMemory::new(&[range], backing).unwrap(), range)
    }

    #[test]
    fn cleared_memory_is_zero_and_reusable() {
        for backing in [Backing::Private, Backing::Memfd] {
            let (memory, range) = memory(backing);
            memory.write_bytes(range.start, &[7; 10_000]).unwrap();
            memory.clear().unwrap();
            let mut content = [1; 10_000];
            memory.read_bytes(range.start, &mut content).unwrap();
            assert!(content.iter().all(|byte| *byte == 0));
            memory.write(range.start, &5_u64).unwrap();
            assert_eq!(memory.read::<u64>(range.start).unwrap(), 5);
        }
    }

    #[test]
    fn memory_can_be_touched_forgotten_and_excluded_from_forks() {
        let (memory, range) = memory(Backing::Private);
        memory.touch(range).unwrap();
        memory.forget(range).unwrap();
        memory.write(range.start, &5_u64).unwrap();
        assert_eq!(memory.read::<u64>(range.start).unwrap(), 5);
        // SAFETY: the function does not fork.
        unsafe { memory.exclude_from_forks(|| ()) }.unwrap();
    }

    #[test]
    fn names_of_a_killed_process_do_not_prevent_new_memory() {
        let next = OBJECT_COUNT.load(Ordering::Relaxed);
        // Other tests create objects at the same time, so several of the next names exist.
        let names: Vec<_> = (next..next + 16).map(object_name).collect();
        let flags = shm::OFlags::RDWR | shm::OFlags::CREATE;
        for name in &names {
            shm::open(name, flags, Mode::RUSR | Mode::WUSR).unwrap();
        }
        let created = create_memory_file("test", ByteSize::from_kib(16), Pages::Small);
        for name in &names {
            shm::unlink(name).unwrap();
        }
        created.unwrap();
    }

    #[test]
    fn a_part_of_a_page_is_usable_memory() {
        let range = RamRange {
            start: GuestAddress::new(1 << 32),
            size: ByteSize::from_kib(4),
        };
        for backing in [Backing::Private, Backing::Memfd] {
            let memory = GuestMemory::new(&[range], backing).unwrap();
            memory.write(range.start, &5_u64).unwrap();
            assert_eq!(memory.read::<u64>(range.start).unwrap(), 5);
            let end = range.start.checked_add(range.size).unwrap();
            memory.read::<u64>(end).unwrap_err();
        }
    }

    #[test]
    fn a_memory_file_can_be_mapped_again() {
        let (memory, range) = memory(Backing::Memfd);
        memory.write(range.start, &5_u64).unwrap();
        let file = memory.file().unwrap().try_clone().unwrap();
        let again = GuestMemory::new(&[range], Backing::File(file)).unwrap();
        assert_eq!(again.read::<u64>(range.start).unwrap(), 5);
    }

    #[test]
    fn reserved_pages_are_refused() {
        let size = ReservedPageSize::TwoMebibytes;
        let range = RamRange {
            start: GuestAddress::new(0),
            size: size.size(),
        };
        for backing in [
            Backing::ReservedPages(size),
            Backing::MemfdOfReservedPages(size),
        ] {
            assert!(GuestMemory::new(&[range], backing).is_err());
        }
    }

    #[test]
    fn a_local_file_is_not_remote() {
        assert!(!is_remote(&File::open("/usr/lib/dyld").unwrap()).unwrap());
    }
}
