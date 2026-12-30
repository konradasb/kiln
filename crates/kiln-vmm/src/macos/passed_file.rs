//! The type and the size of a file that another process has passed.
//!
//! The sandbox profile of a VM denies `fstat` for a file that is open only for writing, although
//! it permits writes and seeks. The result of a search for holes depends on the type of the file,
//! and therefore replaces `fstat` there.

use std::fs::File;
use std::io::{self, IsTerminal};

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
    use std::fs::OpenOptions;
    use std::io::{Write, pipe};
    use std::os::fd::OwnedFd;

    use kiln_test_files::TestDirectory;
    use rustix::pty::{OpenptFlags, openpt};

    use super::*;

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
