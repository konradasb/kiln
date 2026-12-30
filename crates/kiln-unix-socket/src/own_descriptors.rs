//! Access to file descriptors of this process by number, such as inherited descriptors.

use std::io;
use std::os::fd::OwnedFd;

use crate::system;

/// Duplicates a file descriptor of this process.
///
/// # Errors
///
/// Fails if the descriptor is not open, or the process has too many open files.
pub fn duplicate_descriptor(number: u32) -> io::Result<OwnedFd> {
    system::duplicate_descriptor(number)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Read, Write, pipe};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn a_number_becomes_its_file() {
        let (mut reader, writer) = pipe().unwrap();
        let number = u32::try_from(writer.as_raw_fd()).unwrap();
        let duplicate = duplicate_descriptor(number).unwrap();
        drop(writer);
        File::from(duplicate).write_all(b"kiln").unwrap();
        let mut content = String::new();
        reader.read_to_string(&mut content).unwrap();
        assert_eq!(content, "kiln");
    }

    #[test]
    fn sockets_and_directories_have_duplicates() {
        let (socket, mut other) = UnixStream::pair().unwrap();
        let number = u32::try_from(socket.as_raw_fd()).unwrap();
        let duplicate = UnixStream::from(duplicate_descriptor(number).unwrap());
        (&duplicate).write_all(b"kiln").unwrap();
        other.write_all(b"back").unwrap();
        let mut content = [0; 4];
        other.read_exact(&mut content).unwrap();
        assert_eq!(&content, b"kiln");
        (&duplicate).read_exact(&mut content).unwrap();
        assert_eq!(&content, b"back");

        let directory = File::open("/").unwrap();
        let number = u32::try_from(directory.as_raw_fd()).unwrap();
        let duplicate = File::from(duplicate_descriptor(number).unwrap());
        assert!(duplicate.metadata().unwrap().is_dir());
    }

    #[test]
    fn a_number_without_a_file_is_refused() {
        for number in [999_999, u32::MAX] {
            duplicate_descriptor(number).unwrap_err();
        }
    }
}
