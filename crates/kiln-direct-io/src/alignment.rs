//! The alignment that a file requires for direct I/O.

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::OpenOptionsExt;

use thiserror::Error;

#[cfg(target_os = "linux")]
mod open_file;
#[cfg(not(target_os = "linux"))]
#[path = "alignment/absent.rs"]
mod open_file;

use open_file::{DIRECT_FLAG, is_direct};

/// The use of the page cache of the host for the files of a disk.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PageCache {
    /// Reads and writes copy data from and to the page cache.
    #[default]
    Used,
    /// Reads and writes transfer data between the storage and the process, with `O_DIRECT`.
    Bypassed,
}

impl PageCache {
    /// Returns the use of an open file.
    #[must_use]
    pub fn of(file: &File) -> Self {
        if is_direct(file) {
            Self::Bypassed
        } else {
            Self::Used
        }
    }

    /// Adds the flag for this use to the options of an open. It replaces other custom flags.
    pub fn apply_to(self, options: &mut OpenOptions) -> &mut OpenOptions {
        match self {
            Self::Used => options,
            Self::Bypassed => options.custom_flags(self.custom_flags()),
        }
    }

    /// Returns the cause of a failed open with this use, if the file does not support direct I/O.
    #[must_use]
    pub fn cause_of(self, error: &io::Error) -> Option<AlignmentError> {
        // Linux has no other reason for `EINVAL` with the options of Kiln. The standard library
        // uses the same kind for a path with a zero, but without a number.
        let is_invalid = error.kind() == ErrorKind::InvalidInput && error.raw_os_error().is_some();
        (self == Self::Bypassed && is_invalid).then_some(AlignmentError::NotSupported)
    }

    /// Returns the custom flags for an open with this use.
    #[must_use]
    pub fn custom_flags(self) -> i32 {
        match self {
            Self::Used => 0,
            Self::Bypassed => DIRECT_FLAG,
        }
    }

    /// Checks that a file that is open for this use supports it.
    ///
    /// # Errors
    ///
    /// Fails if the file must bypass the page cache, but is on a tmpfs, or if its file system or
    /// its storage does not support direct I/O.
    pub fn check(self, file: &File) -> Result<(), AlignmentError> {
        match self {
            Self::Used => Ok(()),
            Self::Bypassed => Alignment::of(file).map(drop),
        }
    }
}

/// The alignment of direct I/O to a file. Both values are powers of two, and at most
/// [`Alignment::MAX`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Alignment {
    /// The alignment of the address of each buffer.
    memory: u16,
    /// The alignment of the position in the file, and of the size of each buffer.
    block: u16,
}

/// The reason why a file does not support direct I/O.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AlignmentError {
    /// The file system refuses `O_DIRECT`, or would ignore it.
    #[error("the file system does not support direct I/O for this file")]
    NotSupported,
    /// The file is in the memory of the host.
    #[error("the file is on a tmpfs, whose files are in the page cache")]
    InMemory,
    /// The file is open without `O_DIRECT`.
    #[error("the file is open without `O_DIRECT`, but the disk uses direct I/O")]
    NotDirect,
    /// The storage has larger blocks than Kiln supports.
    #[error("direct I/O to this file requires an alignment of {0} bytes, and Kiln supports 4096")]
    TooCoarse(u32),
    /// The host does not return the properties of the file.
    #[error("cannot determine the alignment for direct I/O: {0}")]
    Unknown(#[source] io::Error),
}

impl Alignment {
    /// The coarsest supported alignment, which suits all common drives and file systems. It is also
    /// the alignment of a file whose requirements are unknown.
    pub const MAX: Self = Self {
        memory: 4096,
        block: 4096,
    };

    /// Returns an alignment.
    ///
    /// # Errors
    ///
    /// Fails if a value is zero, which means that the file does not support direct I/O, or if it is
    /// larger than that of [`Self::MAX`].
    pub fn new(memory: u32, block: u32) -> Result<Self, AlignmentError> {
        let checked = |value: u32| match u16::try_from(value) {
            Ok(0) => Err(AlignmentError::NotSupported),
            Ok(value) if value.is_power_of_two() && value <= Self::MAX.block => Ok(value),
            _ => Err(AlignmentError::TooCoarse(value)),
        };
        Ok(Self {
            memory: checked(memory)?,
            block: checked(block)?,
        })
    }

    /// Returns the size of a block: the alignment of positions and sizes.
    #[must_use]
    pub fn block_size(self) -> u16 {
        self.block
    }

    /// Returns the alignment of the address of a buffer.
    #[must_use]
    pub(crate) fn of_memory(self) -> u16 {
        self.memory
    }

    /// Returns the alignment that meets the requirements of both files.
    #[must_use]
    pub fn coarser(self, other: Self) -> Self {
        Self {
            memory: self.memory.max(other.memory),
            block: self.block.max(other.block),
        }
    }

    /// Returns whether a file of this size consists of whole blocks.
    #[must_use]
    pub fn divides(self, size: u64) -> bool {
        size.is_multiple_of(self.block.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unusable_alignments_are_refused() {
        assert!(matches!(
            Alignment::new(0, 0),
            Err(AlignmentError::NotSupported)
        ));
        for value in [3, 8192, 1 << 16, u32::MAX] {
            assert!(matches!(
                Alignment::new(512, value),
                Err(AlignmentError::TooCoarse(refused)) if refused == value
            ));
        }
        assert_eq!(Alignment::new(4096, 4096).unwrap(), Alignment::MAX);
    }

    #[test]
    fn only_a_refusal_of_the_kernel_means_no_support() {
        // The number of `EINVAL` is the same on all systems.
        let refused = io::Error::from_raw_os_error(22);
        assert!(PageCache::Bypassed.cause_of(&refused).is_some());
        assert!(PageCache::Used.cause_of(&refused).is_none());
        let invalid_path = File::open("a\0b").unwrap_err();
        assert!(PageCache::Bypassed.cause_of(&invalid_path).is_none());
    }

    #[test]
    fn the_coarser_alignment_meets_both() {
        let first = Alignment::new(4, 4096).unwrap();
        let second = Alignment::new(512, 512).unwrap();
        assert_eq!(first.coarser(second), Alignment::new(512, 4096).unwrap());
        assert!(second.divides(1536) && !first.divides(1536));
    }
}
