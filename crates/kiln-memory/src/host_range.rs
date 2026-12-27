//! Validated ranges of guest memory for system calls that transfer data.
//!
//! The kernel accesses the ranges by address. Kiln itself does not read the data, so concurrent
//! changes by the guest are harmless.

use std::marker::PhantomData;
use std::ptr::NonNull;
use std::sync::OnceLock;

use kiln_units::ByteSize;

use crate::GuestMemory;
use crate::mapping::Mapping;
use crate::written_pages::WrittenPages;

/// A validated range of guest memory that a system call may read.
#[derive(Debug)]
pub struct HostRange<'a> {
    /// The address in this process.
    start: NonNull<u8>,
    /// The size.
    size: ByteSize,
    /// The mapping, which must exist for as long as this value.
    memory: PhantomData<&'a GuestMemory>,
}

impl<'a> HostRange<'a> {
    /// Returns the range at `offset` of a mapping, or `None` if the mapping does not contain it.
    pub(crate) fn new(mapping: &'a Mapping, offset: usize, size: ByteSize) -> Option<Self> {
        let start = mapping.pointer(offset, size.as_usize())?;
        Some(Self {
            start,
            size,
            memory: PhantomData,
        })
    }

    /// Returns the address in this process. It must not be converted to a reference, because the
    /// guest can change the content.
    #[must_use]
    pub fn as_ptr(&self) -> *const u8 {
        self.start.as_ptr()
    }

    /// Returns the size.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        self.size
    }
}

/// A validated range of guest memory that a system call may write. Its pages are marked as written
/// on drop, and not earlier: a migration that copied a page before the data arrived must copy it
/// again.
#[derive(Debug)]
pub struct WritableHostRange<'a> {
    /// The range.
    range: HostRange<'a>,
    /// The offset of the range in its region.
    offset: usize,
    /// The record of written pages. Whether pages are tracked is decided on drop, because a
    /// migration may start during the system call.
    written: &'a OnceLock<WrittenPages>,
}

impl<'a> WritableHostRange<'a> {
    /// Returns a range that marks its pages in `written`.
    pub(crate) fn new(
        range: HostRange<'a>,
        offset: usize,
        written: &'a OnceLock<WrittenPages>,
    ) -> Self {
        Self {
            range,
            offset,
            written,
        }
    }

    /// Returns the address in this process. It must not be converted to a reference, because the
    /// guest can change the content.
    #[must_use]
    pub fn as_mut_ptr(&self) -> *mut u8 {
        self.range.start.as_ptr()
    }

    /// Returns the size.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        self.range.size
    }
}

impl Drop for WritableHostRange<'_> {
    fn drop(&mut self) {
        if let Some(written) = self.written.get() {
            written.mark(self.offset, self.range.size);
        }
    }
}
