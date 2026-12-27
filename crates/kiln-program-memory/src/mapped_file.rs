//! Read-only segments of the program's file.

use std::ffi::{c_int, c_void};
use std::io;
use std::ops::Range;

use libc::{
    _SC_PAGESIZE, MADV_DONTNEED, MADV_POPULATE_READ, PF_W, PT_LOAD, dl_iterate_phdr, dl_phdr_info,
};

/// Unmaps all code and constants of this program. Later accesses map the pages again from the page
/// cache, which takes about 1 µs for each 64 KiB.
///
/// Breakpoints of a debugger are modifications of the code, and are lost.
///
/// # Errors
///
/// Fails if the kernel rejects the request. The program is not affected.
pub fn unmap_unused() -> io::Result<()> {
    advise(MADV_DONTNEED)
}

/// Maps all code and constants of this program, so that their first use causes no page fault. Reads
/// the pages from the file if they are not in the page cache.
///
/// # Errors
///
/// Fails if the kernel rejects the request, as Linux does before version 5.14. The program is not
/// affected.
pub fn map_ahead() -> io::Result<()> {
    advise(MADV_POPULATE_READ)
}

/// Makes a request to the kernel for all code and constants. The request must not change any
/// content.
fn advise(advice: c_int) -> io::Result<()> {
    for range in unwritten_ranges()? {
        let length = range.end.saturating_sub(range.start);
        let start: *mut c_void = std::ptr::with_exposed_provenance_mut(range.start);
        // SAFETY: the range consists of whole pages of a read-only mapping of the program's file.
        // Both kinds of advice only map or unmap pages: the next access of any thread reads the
        // same bytes from the file.
        if unsafe { libc::madvise(start, length, advice) } == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Returns the address ranges of the program's code and constants. Data that the loader has
/// modified, such as relocated pointers, is in other segments. These are marked as writable, even
/// if the loader protects them later.
fn unwritten_ranges() -> io::Result<Vec<Range<usize>>> {
    let page_size = page_size()?;
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let argument: *mut Vec<Range<usize>> = &raw mut ranges;
    // SAFETY: the callback receives a pointer to `ranges`, which nothing else accesses until the
    // function returns.
    unsafe { dl_iterate_phdr(Some(add_segments), argument.cast()) };
    for range in &mut ranges {
        // The kernel maps whole pages, and segments never share a page.
        range.start = range.start / page_size * page_size;
        range.end = range.end.next_multiple_of(page_size);
    }
    Ok(ranges)
}

/// Appends the read-only segments of a program to the vector at `argument`.
///
/// # Safety
///
/// `info` must come from `dl_iterate_phdr`, and `argument` must point to a `Vec<Range<usize>>` that
/// nothing else accesses.
unsafe extern "C" fn add_segments(
    info: *mut dl_phdr_info,
    _: libc::size_t,
    argument: *mut c_void,
) -> c_int {
    // SAFETY: the caller guarantees that both pointers are valid and not aliased.
    let (info, ranges) = unsafe { (&*info, &mut *argument.cast::<Vec<Range<usize>>>()) };
    // SAFETY: the C library provides the address and the number of the headers, which stay mapped
    // for the lifetime of the program.
    let headers = unsafe { std::slice::from_raw_parts(info.dlpi_phdr, info.dlpi_phnum.into()) };
    for header in headers {
        if header.p_type == PT_LOAD && header.p_flags & PF_W == 0 {
            let address = |offset: u64| usize::try_from(info.dlpi_addr.wrapping_add(offset));
            let end = header.p_vaddr.wrapping_add(header.p_memsz);
            if let (Ok(start), Ok(end)) = (address(header.p_vaddr), address(end)) {
                ranges.push(start..end);
            }
        }
    }
    // A value other than zero ends the iteration. The first entry is the program itself, and the
    // rest are libraries.
    1
}

/// Returns the page size of the host.
fn page_size() -> io::Result<usize> {
    // SAFETY: the call only returns a number.
    let size = unsafe { libc::sysconf(_SC_PAGESIZE) };
    usize::try_from(size).map_err(|_| io::Error::last_os_error())
}

#[cfg(test)]
mod tests {
    use std::mem::MaybeUninit;

    use super::*;

    /// Returns the number of page faults of this thread.
    fn faults() -> i64 {
        let mut usage = MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: the kernel fills in the structure, for which all-zero bytes are valid too.
        let usage = unsafe {
            libc::getrusage(libc::RUSAGE_THREAD, usage.as_mut_ptr());
            usage.assume_init()
        };
        usage.ru_minflt + usage.ru_majflt
    }

    #[test]
    #[expect(
        clippy::as_conversions,
        reason = "the address of a function requires a cast"
    )]
    fn only_code_and_constants_are_found() {
        static CONSTANT: [u8; 3] = [1, 2, 3];
        static VARIABLE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(7);
        let ranges = unwritten_ranges().unwrap();
        let has = |address: usize| ranges.iter().any(|range| range.contains(&address));
        let code: fn() -> io::Result<()> = unmap_unused;
        assert!(has((code as *const ()).addr()));
        assert!(has((&raw const CONSTANT).addr()));
        assert!(!has((&raw const VARIABLE).addr()));
        assert!(!has((&raw const ranges).addr()));
    }

    #[test]
    fn the_program_goes_on_with_less() {
        map_ahead().unwrap();
        faults();
        let before = faults();
        let mapped = faults();
        assert_eq!(mapped, before);
        // The kernel chooses how much it maps at once: all of a program as small as this one.
        unmap_unused().unwrap();
        let after = faults();
        assert!(after > mapped, "nothing was unmapped");
    }
}
