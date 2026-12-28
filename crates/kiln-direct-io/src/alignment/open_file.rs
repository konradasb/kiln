//! The flag and the alignment of open files.

use std::fs::File;

use rustix::fs::{AtFlags, FileType, OFlags, StatxFlags, fcntl_getfl, fstat, fstatfs, statx};
use rustix::io::Errno;

use super::{Alignment, AlignmentError};
use crate::AlignedBuffer;

/// `TMPFS_MAGIC`: the type of a tmpfs.
const TMPFS: u32 = 0x0102_1994;

/// The flag of an open for direct I/O.
pub(super) const DIRECT_FLAG: i32 = OFlags::DIRECT.bits().cast_signed();

/// Checks that a file that is open with `O_DIRECT` supports direct I/O.
pub(super) fn check_support(file: &File) -> Result<(), AlignmentError> {
    Alignment::of(file).map(drop)
}

/// Returns whether a file is open with `O_DIRECT`.
pub(super) fn is_direct(file: &File) -> bool {
    // The call only fails for a closed file.
    fcntl_getfl(file).is_ok_and(|flags| flags.contains(OFlags::DIRECT))
}

impl Alignment {
    /// Returns the alignment of a file that this process has opened with `O_DIRECT`. Linux 6.1
    /// and later report it for the common file systems. Otherwise, the result is
    /// [`Self::MAX`].
    ///
    /// # Errors
    ///
    /// Fails if the file does not support direct I/O, or if it is on a tmpfs.
    pub fn of(file: &File) -> Result<Self, AlignmentError> {
        let unknown = |error: Errno| AlignmentError::Unknown(error.into());
        // For a block device, `fstatfs` describes the file system of the device node.
        let kind = FileType::from_raw_mode(fstat(file).map_err(unknown)?.st_mode);
        let system = fstatfs(file).map_err(unknown)?;
        if kind == FileType::RegularFile && u32::try_from(system.f_type) == Ok(TMPFS) {
            return Err(AlignmentError::InMemory);
        }
        // Hosts before Linux 6.1 ignore the unknown request, and some sandboxes refuse `statx`.
        let status = statx(file, "", AtFlags::EMPTY_PATH, StatxFlags::DIOALIGN);
        if let Ok(status) = status
            && StatxFlags::from_bits_retain(status.stx_mask).contains(StatxFlags::DIOALIGN)
        {
            return Self::new(status.stx_dio_mem_align, status.stx_dio_offset_align);
        }
        // An empty file accepts every read. Its first write then reports the error.
        AlignedBuffer::new(1).read_front(file, 0).map_err(|error| {
            match Errno::from_io_error(&error) {
                Some(Errno::INVAL) => AlignmentError::NotSupported,
                _ => AlignmentError::Unknown(error),
            }
        })?;
        Ok(Self::MAX)
    }

    /// Returns the alignment of a file that another process has opened, or nothing if the file
    /// uses the page cache. A confined process cannot query the alignment, so the result is
    /// always [`Self::MAX`].
    #[must_use]
    pub fn of_passed(file: &File) -> Option<Self> {
        is_direct(file).then_some(Self::MAX)
    }
}
