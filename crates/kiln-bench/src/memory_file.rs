//! A file on a tmpfs, for the workloads of fio.
//!
//! A physical disk would limit all VMMs equally, and hide the overhead of each.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::scratch::{ScratchDirectory, ScratchError};

/// A directory on a tmpfs.
const MEMORY_FILE_SYSTEM: &str = "/dev/shm";

/// The size of the file in MiB.
const SIZE_MIB: usize = 512;

/// The error of the creation of a file.
#[derive(Debug, Error)]
pub(crate) enum MemoryFileError {
    /// The directory could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
    /// The file could not be written.
    #[error("cannot write a file on a tmpfs: {0}")]
    File(#[from] io::Error),
}

/// A file on a tmpfs, alone in its directory. Both are removed on drop.
#[derive(Debug)]
pub(crate) struct MemoryFile {
    /// The directory.
    directory: ScratchDirectory,
}

impl MemoryFile {
    /// The name of the file.
    pub(crate) const NAME: &str = "data";

    /// Creates the file, and writes all of it, because holes would be faster to read.
    pub(crate) fn create() -> Result<Self, MemoryFileError> {
        let directory = ScratchDirectory::create(Path::new(MEMORY_FILE_SYSTEM))?;
        let mebibyte = vec![0xA5; 1024 * 1024];
        let mut file = File::create_new(directory.path().join(Self::NAME))?;
        (0..SIZE_MIB).try_for_each(|_| file.write_all(&mebibyte))?;
        Ok(Self { directory })
    }

    /// Returns the path of the directory.
    pub(crate) fn directory(&self) -> &Path {
        self.directory.path()
    }

    /// Returns the path of the file.
    pub(crate) fn path(&self) -> PathBuf {
        self.directory().join(Self::NAME)
    }
}
