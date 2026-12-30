//! The operations on memory and files that differ between the kernels of hosts.
//!
//! Each supported system has one module with the same functions. The rest of the crate does not
//! depend on the system, except for the modules that `lib.rs` builds only on Linux.
#![expect(unsafe_code, reason = "advice changes the pages of a mapping")]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

use std::ffi::c_void;

pub(crate) use system::{
    GUEST_SEES_REPLACED_MEMORY, HAS_FROZEN_COPIES, KEEPS_FREED_CONTENT, KNOWS_FILE_RANGES,
    MappableFile, PAGE_SIZE, PAGED_OUT, READ_ONLY_FILE, create_memory_file, file_ranges,
    flags_for_reserved_pages, frozen_copy, has_private_content, hides_swapped_pages, is_remote,
};

#[cfg(target_os = "macos")]
pub(crate) use system::{map_copy, right_to_copy};

/// Advice to the kernel on a part of a mapping.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PageAdvice {
    /// The content of private pages is no longer needed.
    Discard,
    /// Private pages must contain zeros, and need no memory until the next access.
    Clear,
    /// The pages must also disappear from the file that contains them.
    RemoveFromFile,
    /// The pages are confidential, and must not be part of a core dump.
    ExcludeFromCoreDumps,
    /// Forked processes must not inherit the pages.
    ExcludeFromForks,
    /// Forked processes must inherit the pages again.
    IncludeInForks,
    /// Huge pages are better.
    PreferHugePages,
    /// The mapping must consist of small pages.
    RequireSmallPages,
    /// The pages must be mapped for reads now.
    MapToRead,
    /// The pages must be allocated for writes now. A kernel without this advice returns
    /// [`Errno::INVAL`](rustix::io::Errno::INVAL).
    Allocate,
}

/// Gives advice on `length` bytes from `start`.
///
/// # Safety
///
/// The range must consist of pages of a mapping that the caller owns. For
/// [`PageAdvice::Discard`], [`PageAdvice::Clear`] and [`PageAdvice::RemoveFromFile`], no code may
/// rely on the content.
pub(crate) unsafe fn advise(
    start: *mut c_void,
    length: usize,
    advice: PageAdvice,
) -> rustix::io::Result<()> {
    // SAFETY: the caller guarantees the conditions, which are the same.
    unsafe { system::advise(start, length, advice) }
}
