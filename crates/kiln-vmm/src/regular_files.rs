//! Opens files at paths that the caller does not trust, and creates files.
//!
//! A path can be that of a FIFO, whose open would block, and a directory can contain symbolic links
//! that lead out of it. Snapshots and the files of disks have both problems. An open that blocks
//! would stop the whole process, because the thread that creates a VM also handles signals.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use kiln_image::PageCache;
use rustix::fs::{FileType, Mode, OFlags, fcntl_setfl, fstat, open, openat};
use rustix::io::Errno;

use crate::system;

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
    let lasting = lasting_flags(page_cache)?;
    checked(open(path, FLAGS | lasting, Mode::empty())?, lasting)
}

/// Opens a file for reading at any position. Unlike [`open_regular`], this accepts a device.
///
/// # Errors
///
/// Fails if the file cannot be opened, or is a FIFO or a directory.
pub(crate) fn open_with_positions(path: &Path) -> io::Result<File> {
    let file = open(path, FLAGS, Mode::empty())?;
    match file_type(&file)? {
        FileType::Fifo => {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "the file is a FIFO",
            ));
        }
        // Otherwise only the first read would fail, where the path is unknown.
        FileType::Directory => return Err(Errno::ISDIR.into()),
        _ => {}
    }
    fcntl_setfl(&file, OFlags::empty())?;
    Ok(File::from(file))
}

/// Opens a file for writing, and creates it with this mode if it does not exist. The file keeps
/// only the status flags `lasting`. Its content remains.
///
/// # Errors
///
/// Fails if the file cannot be opened or created, or is a FIFO without a reader.
pub(crate) fn open_for_output(path: &Path, lasting: OFlags, mode: Mode) -> io::Result<File> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NONBLOCK | lasting;
    let file = open(path, flags, mode).map_err(|error| match error {
        Errno::NXIO => {
            let problem = "the file is a FIFO without a reader, a socket, or an absent device";
            io::Error::new(ErrorKind::InvalidInput, problem)
        }
        _ => error.into(),
    })?;
    fcntl_setfl(&file, lasting)?;
    Ok(File::from(file))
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
    let lasting = lasting_flags(page_cache)?;
    let flags = FLAGS | lasting;
    let file = system::open_beneath(directory, name, flags)?;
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
fn lasting_flags(page_cache: PageCache) -> io::Result<OFlags> {
    match page_cache {
        PageCache::Used => Ok(OFlags::empty()),
        PageCache::Bypassed => system::flags_without_page_cache(),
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Read, Write};

    use kiln_test_files::TestDirectory;
    use rustix::fs::{CWD, fcntl_getfl, mknodat};

    use super::*;

    #[test]
    fn a_fifo_does_not_block_an_open() {
        let directory = TestDirectory::new("fifo");
        let path = directory.join("fifo");
        mknodat(CWD, &path, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
        let output = || open_for_output(&path, OFlags::APPEND, Mode::RUSR);
        for refused in [open_with_positions(&path), output()] {
            assert_eq!(refused.unwrap_err().kind(), ErrorKind::InvalidInput);
        }
        let mut reader = open(&path, FLAGS, Mode::empty()).map(File::from).unwrap();
        output().unwrap().write_all(b"output").unwrap();
        let mut read = String::new();
        reader.read_to_string(&mut read).unwrap();
        assert_eq!(read, "output");
    }

    #[test]
    fn a_directory_is_not_a_file_with_positions() {
        let directory = TestDirectory::new("directory");
        let error = open_with_positions(&directory.join("")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::IsADirectory);
    }

    #[test]
    fn an_open_file_has_only_the_required_flags() {
        let directory = TestDirectory::new("flags");
        let path = directory.join("file");
        fs::write(&path, "old ").unwrap();
        let mut file = open_for_output(&path, OFlags::APPEND, Mode::RUSR).unwrap();
        file.write_all(b"new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "old new");
        let status = |file: &File| fcntl_getfl(file).unwrap() & (OFlags::NONBLOCK | OFlags::APPEND);
        assert_eq!(status(&file), OFlags::APPEND);
        for path in [&path, Path::new("/dev/zero")] {
            let file = open_with_positions(path).unwrap();
            assert_eq!(status(&file), OFlags::empty());
        }
    }
}
