//! The type, the size and the path of a file that another process has passed.
//!
//! An open of `/dev/fd/N` duplicates the descriptor on this system. The duplicate shares the lock,
//! the access mode and the flags of the original, and a directory has no files at this path. A file
//! is therefore opened again by the number of its volume and its own number, below `/.vol`. Unlike
//! a name, these numbers always refer to the same file.
//!
//! The sandbox profile of a VM denies `fstat` for a file that is open only for writing, although
//! it permits writes and seeks. The result of a search for holes depends on the type of the file,
//! and therefore replaces `fstat` there.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, ErrorKind, IsTerminal};
use std::os::fd::BorrowedFd;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use rustix::fs::{FileType, SeekFrom, fstat, getpath, lstat, seek};
use rustix::io::Errno;

/// Returns the path with which this process can open a file again. The new open file has its own
/// lock, offset and flags.
///
/// # Errors
///
/// Fails if the file has no path, for example because it was removed.
pub(crate) fn path_of(file: BorrowedFd<'_>) -> io::Result<PathBuf> {
    let open = fstat(file)?;
    let is_this_file = |path: &PathBuf| {
        lstat(path).is_ok_and(|found| (found.st_dev, found.st_ino) == (open.st_dev, open.st_ino))
    };
    let numbers = PathBuf::from(format!("/.vol/{}/{}", open.st_dev, open.st_ino));
    if is_this_file(&numbers) {
        return Ok(numbers);
    }
    // Devices and some file systems have no such numbers.
    let name = PathBuf::from(OsString::from_vec(getpath(file)?.into_bytes()));
    if is_this_file(&name) {
        Ok(name)
    } else {
        Err(ErrorKind::NotFound.into())
    }
}

/// Returns the type and the size of a file. No other thread may use the position of the file
/// meanwhile.
pub(crate) fn type_and_size(file: &File) -> io::Result<(FileType, u64)> {
    match fstat(file) {
        Ok(status) => {
            let size = u64::try_from(status.st_size).map_err(io::Error::other)?;
            Ok((FileType::from_raw_mode(status.st_mode), size))
        }
        Err(Errno::PERM) => Ok(type_and_size_from_seek(file)?),
        Err(error) => Err(error.into()),
    }
}

/// Returns the type and the size of a file, from the results of seeks.
fn type_and_size_from_seek(file: &File) -> Result<(FileType, u64), Errno> {
    let position = seek(file, SeekFrom::Current(0));
    match seek(file, SeekFrom::Hole(0)) {
        // An empty file has no holes.
        Ok(_) | Err(Errno::NXIO) => {}
        // A FIFO and a terminal have no position.
        Err(Errno::SPIPE) if !file.is_terminal() => return Ok((FileType::Fifo, 0)),
        Err(Errno::SPIPE | Errno::NODEV) => return Ok((FileType::CharacterDevice, 0)),
        Err(error) => return Err(error),
    }
    let size = seek(file, SeekFrom::End(0));
    // The next write to a stream continues at its position.
    seek(file, SeekFrom::Start(position?))?;
    Ok((FileType::RegularFile, size?))
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::io::{Read, Write, pipe};
    use std::os::fd::{AsFd, OwnedFd};

    use kiln_test_files::TestDirectory;
    use rustix::pty::{OpenptFlags, openpt};

    use super::*;

    #[test]
    fn a_path_refers_to_the_same_file_until_its_removal() {
        let directory = TestDirectory::new("path-of-file");
        let [first, second] = ["first", "second"].map(|name| directory.join(name));
        fs::write(&first, "content").unwrap();
        let file = File::open(&first).unwrap();
        let path = path_of(file.as_fd()).unwrap();
        fs::rename(&first, &second).unwrap();
        fs::write(&first, "another file").unwrap();
        for path in [path, path_of(file.as_fd()).unwrap()] {
            assert_eq!(fs::read_to_string(path).unwrap(), "content");
        }
        // The offset is not shared.
        assert_eq!(io::read_to_string(&file).unwrap(), "content");

        fs::remove_file(&second).unwrap();
        let removed = path_of(file.as_fd()).unwrap_err();
        assert_eq!(removed.kind(), ErrorKind::NotFound);
    }

    #[test]
    fn a_device_can_be_opened_again() {
        let null = File::open("/dev/null").unwrap();
        let path = path_of(null.as_fd()).unwrap();
        assert_eq!(File::open(path).unwrap().read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn a_regular_file_has_a_size_without_its_metadata() {
        let directory = TestDirectory::new("passed-file");
        let mut file = File::create(directory.join("file")).unwrap();
        let regular = |size| Ok((FileType::RegularFile, size));
        assert_eq!(type_and_size_from_seek(&file), regular(0));
        file.write_all(b"abc").unwrap();
        assert_eq!(type_and_size_from_seek(&file), regular(3));
        assert_eq!(type_and_size(&file).unwrap(), (FileType::RegularFile, 3));
        // The next write is still at the end.
        file.write_all(b"def").unwrap();
        assert_eq!(type_and_size_from_seek(&file), regular(6));
    }

    #[test]
    fn other_files_are_not_regular() {
        let null = OpenOptions::new().write(true).open("/dev/null").unwrap();
        let device = Ok((FileType::CharacterDevice, 0));
        assert_eq!(type_and_size_from_seek(&null), device);
        let terminal = File::from(openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap());
        assert_eq!(type_and_size_from_seek(&terminal), device);
        let (_reader, writer) = pipe().unwrap();
        let writer = File::from(OwnedFd::from(writer));
        assert_eq!(type_and_size_from_seek(&writer), Ok((FileType::Fifo, 0)));
    }
}
