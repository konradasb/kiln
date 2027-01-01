//! The system calls of macOS.

use std::io;
use std::os::fd::BorrowedFd;

use rustix::fs::{fcntl_fullfsync, fsync};
use rustix::io::Errno;

/// Makes the content and the attributes of a file durable. Some file systems, such as SMB with some
/// servers, support only `fsync`.
pub(crate) fn sync_all(file: BorrowedFd<'_>) -> Result<(), Errno> {
    match fcntl_fullfsync(file) {
        Err(Errno::NOTSUP | Errno::OPNOTSUPP | Errno::NODEV | Errno::INVAL | Errno::NOTTY) => {
            fsync(file)
        }
        result => result,
    }
}

/// Like [`sync_all`], because this system does not separate the content from the attributes.
pub(crate) fn sync_data(file: BorrowedFd<'_>) -> Result<(), Errno> {
    sync_all(file)
}

/// Does nothing. The operation is only a hint.
#[expect(clippy::unnecessary_wraps, reason = "the signature is that of Linux")]
pub(crate) fn begin_write_back(_: BorrowedFd<'_>, _: i64, _: i64) -> io::Result<()> {
    Ok(())
}

/// Does nothing. After a failed write-back, this system keeps the data.
#[expect(clippy::unnecessary_wraps, reason = "the signature is that of Linux")]
pub(crate) fn check_write_back(_: BorrowedFd<'_>) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    #[test]
    fn a_file_without_support_for_a_full_sync_can_be_synced() {
        let file = File::open("/dev/null").unwrap();
        crate::sync_all(&file).unwrap();
        crate::sync_data(&file).unwrap();
        #[expect(clippy::disallowed_methods, reason = "shows why this crate exists")]
        let standard = file.sync_all();
        standard.unwrap_err();
    }
}
