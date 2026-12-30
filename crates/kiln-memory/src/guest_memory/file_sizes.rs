//! Detection of truncated files with guest memory.
//!
//! A thread of Kiln that accesses a page behind the end of a file receives a signal. A vCPU does
//! not always cause one: on x86-64, KVM repeats the access forever, and the guest hangs. The owner
//! of a VM therefore compares the sizes of the files with the required sizes from time to time.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_units::ByteSize;
use rustix::fs::{FileType, fstat};

use super::{AttachedFile, GuestMemory};
use crate::MemoryError;
use crate::host::is_remote;

/// A mapped file and its required size.
#[derive(Debug)]
pub(super) struct SizedFile {
    /// The file.
    file: File,
    /// The required size in bytes. It is zero for a device, whose metadata does not contain a size.
    size: u64,
}

impl SizedFile {
    /// Returns a file that requires this size, or `None` if the file system can block a later
    /// comparison. The caller has compared the size with that of the file before the mapping. The
    /// current size could already be smaller.
    pub(super) fn new(file: &File, size: ByteSize) -> io::Result<Option<Self>> {
        if is_remote(file)? {
            return Ok(None);
        }
        let is_regular = FileType::from_raw_mode(fstat(file)?.st_mode).is_file();
        Ok(Some(Self {
            size: if is_regular { size.as_u64() } else { 0 },
            file: file.try_clone()?,
        }))
    }

    /// Returns the descriptor of the file.
    pub(super) fn descriptor(&self) -> RawFd {
        self.file.as_raw_fd()
    }

    /// Returns whether the file is too small.
    fn is_truncated(&self) -> bool {
        // An error says nothing about the size.
        let found = fstat(&self.file);
        found.is_ok_and(|found| u64::try_from(found.st_size).is_ok_and(|size| size < self.size))
    }
}

/// The files with the RAM of the guest whose sizes can be compared, until the memory is cleared.
/// Those of the attached files are in their [`AttachedFile`].
#[derive(Debug, Default)]
pub(super) struct FileSizes(Mutex<Vec<SizedFile>>);

impl FileSizes {
    /// Records the required size of a file, unless the file system can block a later comparison.
    pub(super) fn record(&self, file: &File, size: ByteSize) -> io::Result<()> {
        self.files().extend(SizedFile::new(file, size)?);
        Ok(())
    }

    /// Discards the files, which are no longer needed.
    pub(super) fn forget(&self) {
        self.files().clear();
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
        !self.shared.sizes.files().is_empty() || !self.descriptors_of_files().is_empty()
    }

    /// Returns the descriptors that [`Self::check_file_sizes`] uses. A forked process that uses the
    /// memory must not close them.
    #[must_use]
    pub fn descriptors_to_check(&self) -> Vec<RawFd> {
        let files = self.shared.sizes.files();
        let ram = files.iter().map(SizedFile::descriptor);
        ram.chain(self.descriptors_of_files()).collect()
    }

    /// Checks that no file with guest memory was truncated. This check requires one system call for
    /// each file, and never waits for the storage. It omits files on network file systems.
    ///
    /// # Errors
    ///
    /// Fails if a file is smaller than its mapping requires.
    pub fn check_file_sizes(&self) -> Result<(), MemoryError> {
        let is_truncated = |file: &AttachedFile| file.size().is_some_and(SizedFile::is_truncated);
        let cause = if self.files().with(|files| files.iter().any(is_truncated)) {
            MemoryError::AttachedFileLost
        } else if self
            .shared
            .sizes
            .files()
            .iter()
            .any(SizedFile::is_truncated)
        {
            MemoryError::FileLost
        } else {
            return Ok(());
        };
        let cause = Arc::new(cause);
        self.declare_lost(Arc::clone(&cause));
        Err(MemoryError::Lost { cause })
    }
}

#[cfg(test)]
mod tests {
    use kiln_test_files::unlinked_file;
    use kiln_units::GuestAddress;

    use super::*;
    use crate::{Backing, FileAccess, FileToAttach, RamRange};

    /// The size of the memory and of the files.
    const SIZE: ByteSize = ByteSize::from_mib(2);

    fn memory() -> GuestMemory {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: SIZE,
        };
        GuestMemory::new(&[ram], Backing::Private).unwrap()
    }

    /// Returns a file that was truncated after its size had been checked.
    fn truncated_file() -> File {
        let file = unlinked_file(b"content");
        file.set_len(SIZE.as_u64() - 1).unwrap();
        file
    }

    #[test]
    fn a_file_that_was_truncated_before_its_mapping_is_a_loss() {
        let memory = memory();
        memory.check_size_of(&truncated_file()).unwrap();
        let Err(MemoryError::Lost { cause }) = memory.check_file_sizes() else {
            unreachable!("the loss is not reported");
        };
        assert!(matches!(*cause, MemoryError::FileLost));
    }

    #[test]
    fn an_attached_file_that_was_truncated_before_its_mapping_is_a_loss() {
        let memory = memory();
        let file = FileToAttach {
            file: &truncated_file(),
            size: SIZE,
            access: FileAccess::ReadOnly,
            start: None,
        };
        memory.attach_files(&[file]).unwrap();
        let Err(MemoryError::Lost { cause }) = memory.check_file_sizes() else {
            unreachable!("the loss is not reported");
        };
        assert!(matches!(*cause, MemoryError::AttachedFileLost));
    }
}
