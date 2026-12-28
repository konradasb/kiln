//! Opens files that the caller does not trust, for reading, and creates files next to them.
//!
//! A path can be that of a FIFO, whose open would block, and a directory can contain symbolic links
//! that lead out of it. Snapshots and the files of disks have both problems.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use kiln_image::PageCache;
use rustix::fs::{FileType, Mode, OFlags, ResolveFlags, fcntl_setfl, fstat, open, openat, openat2};

/// The flags of every open. Without `NONBLOCK`, the open of a FIFO would block until it has a
/// writer.
const FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);

/// Opens the regular file at a path.
///
/// # Errors
///
/// Fails if the file cannot be opened, or is not a regular file.
pub(crate) fn open_regular(path: &Path, page_cache: PageCache) -> io::Result<File> {
    let lasting = lasting_flags(page_cache);
    checked(open(path, FLAGS | lasting, Mode::empty())?, lasting)
}

/// Opens a regular file in an open directory. `name` is a relative path. No symbolic link in it can
/// lead out of the directory, because the root directory of a jail would not stop such a link.
///
/// # Errors
///
/// Fails if the file cannot be opened, is not a regular file, or is outside the directory.
pub(crate) fn open_regular_in(
    directory: impl AsFd,
    name: &Path,
    page_cache: PageCache,
) -> io::Result<File> {
    let lasting = lasting_flags(page_cache);
    let flags = FLAGS | lasting;
    let file = openat2(directory, name, flags, Mode::empty(), ResolveFlags::BENEATH)?;
    checked(file, lasting)
}

/// Opens a regular file in an open directory for reading and writing, and creates it if it does not
/// exist. Only the current user has access to a new file. `name` is a file name, which must not be
/// that of a symbolic link.
///
/// # Errors
///
/// Fails if the file cannot be opened or created, or is not a regular file.
pub(crate) fn create_regular_in(directory: impl AsFd, name: &Path) -> io::Result<File> {
    let flags =
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let file = openat(directory, name, flags, Mode::RUSR | Mode::WUSR)?;
    checked(file, OFlags::empty())
}

/// Returns the status flags that a file keeps after the open.
fn lasting_flags(page_cache: PageCache) -> OFlags {
    match page_cache {
        PageCache::Used => OFlags::empty(),
        PageCache::Bypassed => OFlags::DIRECT,
    }
}

/// Returns the type of an open file.
pub(crate) fn file_type(file: impl AsFd) -> io::Result<FileType> {
    Ok(FileType::from_raw_mode(fstat(file)?.st_mode))
}

/// Checks that an open file is a regular one.
///
/// # Errors
///
/// Fails if it is not.
pub(crate) fn require_regular(file: impl AsFd) -> io::Result<()> {
    if file_type(file)? == FileType::RegularFile {
        return Ok(());
    }
    Err(io::Error::new(
        ErrorKind::InvalidInput,
        "not a regular file",
    ))
}

/// Returns the file if it is a regular one, with only the status flags `lasting`, and therefore
/// without `NONBLOCK`.
fn checked(file: OwnedFd, lasting: OFlags) -> io::Result<File> {
    require_regular(&file)?;
    // Otherwise io_uring would fail requests for data that is not in the page cache.
    fcntl_setfl(&file, lasting)?;
    Ok(File::from(file))
}
