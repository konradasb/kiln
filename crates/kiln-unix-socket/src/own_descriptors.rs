//! Access to file descriptors of this process by number, such as inherited descriptors.

use std::io;
use std::os::fd::OwnedFd;

/// Duplicates a file descriptor of this process.
///
/// # Errors
///
/// Fails if the descriptor is not open, or the process has too many open files.
#[cfg(target_os = "linux")]
pub fn duplicate_descriptor(number: u32) -> io::Result<OwnedFd> {
    use rustix::process::{PidfdFlags, PidfdGetfdFlags, getpid, pidfd_getfd, pidfd_open};

    let number = i32::try_from(number).map_err(|_| io::ErrorKind::InvalidInput)?;
    // Creating a `BorrowedFd` from a number requires `unsafe`. Here, the kernel validates the
    // number.
    let this_process = pidfd_open(getpid(), PidfdFlags::empty())?;
    Ok(pidfd_getfd(this_process, number, PidfdGetfdFlags::empty())?)
}

/// Always fails, because file descriptors are passed to Kiln only on Linux.
///
/// # Errors
///
/// Always.
#[cfg(not(target_os = "linux"))]
pub fn duplicate_descriptor(_number: u32) -> io::Result<OwnedFd> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::fs::File;
    use std::io::{Read, Write, pipe};
    use std::os::fd::AsRawFd;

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
    fn a_number_without_a_file_is_refused() {
        for number in [999_999, u32::MAX] {
            duplicate_descriptor(number).unwrap_err();
        }
    }
}
