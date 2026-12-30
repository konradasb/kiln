//! The requests of the disks as entries of an `io_uring`.

use io_uring::types::{Fixed, FsyncFlags};
use io_uring::{opcode, squeue};
use kiln_units::ByteSize;
use libc::iovec;

use crate::disk_file::DiskFile;
use crate::ring::Clearing;

/// The entry of a request. It contains the addresses of its vectors or of its bytes, but does not
/// borrow them.
#[derive(Clone, Debug)]
pub(crate) struct Entry(pub(super) squeue::Entry);

impl Entry {
    /// Returns a read at a position of a file.
    pub(crate) fn read(file: DiskFile, vectors: &[iovec], position: u64) -> Self {
        let read = opcode::Readv::new(registered(file), vectors.as_ptr(), count_of(vectors));
        Self(read.offset(position).build())
    }

    /// Returns a write at a position of a file. A durable write completes when its data is on the
    /// storage.
    pub(crate) fn write(
        file: DiskFile,
        vectors: &[iovec],
        position: u64,
        is_durable: bool,
    ) -> Self {
        let flags = if is_durable { libc::RWF_DSYNC } else { 0 };
        let write = opcode::Writev::new(registered(file), vectors.as_ptr(), count_of(vectors));
        Self(write.offset(position).rw_flags(flags).build())
    }

    /// Returns a write of a page at a position of a file.
    pub(crate) fn write_page(file: DiskFile, page: &[u8], position: u64) -> Self {
        let size = u32::try_from(page.len()).unwrap_or(0);
        let write = opcode::Write::new(registered(file), page.as_ptr(), size);
        Self(write.offset(position).build())
    }

    /// Returns a request that replaces a range of a file with zeros.
    pub(crate) fn clear(file: DiskFile, position: u64, size: ByteSize, clearing: Clearing) -> Self {
        let clear = opcode::Fallocate::new(registered(file), size.as_u64());
        let mode = super::super::mode_of(clearing).bits().cast_signed();
        Self(clear.offset(position).mode(mode).build())
    }

    /// Returns a sync of the data of a file.
    pub(crate) fn sync(file: DiskFile) -> Self {
        let sync = opcode::Fsync::new(registered(file));
        Self(sync.flags(FsyncFlags::DATASYNC).build())
    }

    /// Returns the entry with the index of its slot, which its completion contains.
    pub(crate) fn for_slot(self, index: usize) -> Self {
        // An index always fits.
        Self(self.0.user_data(u64::try_from(index).unwrap_or(u64::MAX)))
    }
}

/// Returns the index of a file among the registered files of a ring.
pub(super) fn registered(file: DiskFile) -> Fixed {
    // The number of files is always small enough.
    Fixed(u32::try_from(file.index()).unwrap_or(u32::MAX))
}

/// Returns the number of vectors.
fn count_of(vectors: &[iovec]) -> u32 {
    u32::try_from(vectors.len()).unwrap_or(u32::MAX)
}
