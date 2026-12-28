//! Opens files that the caller does not trust, for reading.
//!
//! A path can be that of a FIFO, whose open would block, and a directory can contain symbolic links
//! that lead out of it. Snapshots and the files of disks have both problems.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use rustix::fs::{FileType, Mode, OFlags, ResolveFlags, fcntl_setfl, fstat, open, openat2};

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
pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    checked(open(path, FLAGS, Mode::empty())?)
}

/// Opens a regular file in an open directory. `name` is a relative path. No symbolic link in it can
/// lead out of the directory, because the root directory of a jail would not stop such a link.
///
/// # Errors
///
/// Fails if the file cannot be opened, is not a regular file, or is outside the directory.
pub(crate) fn open_regular_in(directory: impl AsFd, name: &Path) -> io::Result<File> {
    let file = openat2(directory, name, FLAGS, Mode::empty(), ResolveFlags::BENEATH)?;
    checked(file)
}

/// Returns the type of an open file.
pub(crate) fn file_type(file: impl AsFd) -> io::Result<FileType> {
    Ok(FileType::from_raw_mode(fstat(file)?.st_mode))
}

/// Returns the file if it is a regular one, without the flag `NONBLOCK`.
fn checked(file: OwnedFd) -> io::Result<File> {
    if file_type(&file)? != FileType::RegularFile {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    // Otherwise io_uring would fail requests for data that is not in the page cache.
    fcntl_setfl(&file, OFlags::empty())?;
    Ok(File::from(file))
}
