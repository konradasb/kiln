//! Detection of truncated files with guest memory.
//!
//! A thread of Kiln that accesses a page behind the end of a file receives a signal. A vCPU does
//! not always cause one: on x86-64, KVM repeats the access forever, and the guest hangs. The owner
//! of a VM therefore compares the sizes of the files with their earlier sizes from time to time.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustix::fs::{FsWord, fstat, fstatfs};

use super::GuestMemory;
use crate::MemoryError;

/// The types of network file systems and of FUSE in `statfs`. A request for the size of a file can
/// block for as long as their server does not respond.
const REMOTE: [FsWord; 6] = [
    0x6969,      // NFS
    0xff53_4d42, // CIFS
    0xfe53_4d42, // SMB2
    0x00c3_6400, // Ceph
    0x0102_1997, // 9P
    0x6573_5546, // FUSE
];

/// The use of a file for guest memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FileUse {
    /// The guest accesses it as an attached file.
    Attached,
    /// It contains the RAM of the guest, until the memory is cleared.
    Ram,
}

/// A file and its size at the time of the mapping.
#[derive(Debug)]
struct SizedFile {
    /// The file.
    file: File,
    /// The size in bytes. A block device has the size zero.
    size: i64,
    /// The use of the file.
    usage: FileUse,
}

/// The files whose sizes can be compared.
#[derive(Debug, Default)]
pub(super) struct FileSizes(Mutex<Vec<SizedFile>>);

impl FileSizes {
    /// Records the current size of a file, unless the file system can block a later comparison.
    pub(super) fn record(&self, file: &File, usage: FileUse) -> io::Result<()> {
        if REMOTE.contains(&fstatfs(file)?.f_type) {
            return Ok(());
        }
        let file = SizedFile {
            size: fstat(file)?.st_size,
            file: file.try_clone()?,
            usage,
        };
        self.files().push(file);
        Ok(())
    }

    /// Discards the files with the RAM of the guest, which are no longer needed.
    pub(super) fn forget_ram(&self) {
        self.files().retain(|file| file.usage != FileUse::Ram);
    }

    /// Returns the use of a file that is smaller than before, if there is one.
    fn truncated(&self) -> Option<FileUse> {
        let files = self.files();
        let mut files = files.iter();
        let is_smaller = |file: &&SizedFile| {
            // An error says nothing about the size.
            fstat(&file.file).is_ok_and(|found| found.st_size < file.size)
        };
        files.find(is_smaller).map(|file| file.usage)
    }

    /// Locks the files.
    fn files(&self) -> MutexGuard<'_, Vec<SizedFile>> {
        // The list is valid after each operation, so it is valid even after a panic.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl GuestMemory {
    /// Returns whether the memory has files that [`Self::check_file_sizes`] can check.
    #[must_use]
    pub fn has_files_to_check(&self) -> bool {
        !self.shared.sizes.files().is_empty()
    }

    /// Returns the descriptors that [`Self::check_file_sizes`] uses. A forked process that uses the
    /// memory must not close them.
    #[must_use]
    pub fn descriptors_to_check(&self) -> Vec<RawFd> {
        let files = self.shared.sizes.files();
        files.iter().map(|file| file.file.as_raw_fd()).collect()
    }

    /// Checks that no file with guest memory was truncated. This check requires one system call for
    /// each file, and never waits for the storage. It omits files on network file systems.
    ///
    /// # Errors
    ///
    /// Fails if a file is smaller than at the time of its mapping.
    pub fn check_file_sizes(&self) -> Result<(), MemoryError> {
        let cause = match self.shared.sizes.truncated() {
            None => return Ok(()),
            Some(FileUse::Attached) => MemoryError::AttachedFileLost,
            Some(FileUse::Ram) => MemoryError::FileLost,
        };
        let cause = Arc::new(cause);
        self.declare_lost(Arc::clone(&cause));
        Err(MemoryError::Lost { cause })
    }
}
