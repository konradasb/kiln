//! The type and the size of a file that another process has passed.
//!
//! The sandbox profile of a VM denies `fstat` for a file that is open only for writing, although
//! it permits writes and seeks. Only a regular file supports the search for holes, which therefore
//! replaces `fstat` there.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::AsFd;

use rustix::fs::{FileType, SeekFrom, fstat, seek};
use rustix::io::Errno;

/// Returns the type and the size of a file. No other thread may use the position of the file
/// meanwhile.
pub(crate) fn type_and_size(file: &File) -> io::Result<(FileType, u64)> {
    match fstat(file) {
        Ok(status) => {
            let size = u64::try_from(status.st_size).map_err(io::Error::other)?;
            Ok((FileType::from_raw_mode(status.st_mode), size))
        }
        Err(Errno::PERM) => Ok((
            FileType::RegularFile,
            size_of_regular_file(file).map_err(|_| ErrorKind::PermissionDenied)?,
        )),
        Err(error) => Err(error.into()),
    }
}

/// Returns the size of a regular file, and an error for any other file.
fn size_of_regular_file(file: impl AsFd) -> Result<u64, Errno> {
    let file = file.as_fd();
    let position = seek(file, SeekFrom::Current(0))?;
    let hole = seek(file, SeekFrom::Hole(0));
    let size = seek(file, SeekFrom::End(0));
    seek(file, SeekFrom::Start(position))?;
    match hole {
        // An empty file has no holes.
        Ok(_) | Err(Errno::NXIO) => size,
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::{Write, pipe};
    use std::os::fd::OwnedFd;

    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn a_regular_file_has_a_size_without_its_metadata() {
        let directory = TestDirectory::new("passed-file");
        let mut file = File::create(directory.join("file")).unwrap();
        assert_eq!(size_of_regular_file(&file), Ok(0));
        file.write_all(b"abc").unwrap();
        assert_eq!(size_of_regular_file(&file), Ok(3));
        assert_eq!(type_and_size(&file).unwrap(), (FileType::RegularFile, 3));
        // The next write is still at the end.
        file.write_all(b"def").unwrap();
        assert_eq!(size_of_regular_file(&file), Ok(6));
    }

    #[test]
    fn other_files_are_not_regular() {
        let null = OpenOptions::new().write(true).open("/dev/null").unwrap();
        size_of_regular_file(&null).unwrap_err();
        let (_reader, writer) = pipe().unwrap();
        size_of_regular_file(OwnedFd::from(writer)).unwrap_err();
    }
}
