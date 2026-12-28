//! Bounded reads of the metadata in an untrusted file.

use std::fs::File;
use std::io::{self, Seek, SeekFrom};
use std::os::unix::fs::FileExt;

use kiln_direct_io::PageCache;
use zerocopy::{FromBytes, IntoBytes};

use crate::{FormatError, ImageFormat};

/// A file of an image.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SourceFile<'file> {
    /// The file.
    file: &'file File,
    /// The index of the file in the map.
    pub(crate) index: u8,
    /// The size in bytes. The file does not change while Kiln uses it. If another program truncates
    /// it nevertheless, reads fail.
    pub(crate) size: u64,
    /// Whether reads use the page cache of the host.
    page_cache: PageCache,
}

impl<'file> SourceFile<'file> {
    /// Returns a file or block device with its current size.
    pub(crate) fn new(mut file: &'file File, index: u8) -> Result<Self, FormatError> {
        let size = file.seek(SeekFrom::End(0));
        let size = size.map_err(|source| FormatError::Read {
            part: "end of the file",
            position: 0,
            source,
        })?;
        Ok(Self {
            file,
            index,
            size,
            page_cache: PageCache::of(file),
        })
    }

    /// Returns the error for a file without the signature of its format.
    pub(crate) fn other_format(&self, expected: ImageFormat) -> FormatError {
        FormatError::OtherFormat {
            expected,
            found: ImageFormat::suggested_by(self.file),
        }
    }

    /// Returns the number of bytes from `position` to the end of the file.
    ///
    /// # Errors
    ///
    /// Fails if there is none.
    pub(crate) fn size_from(&self, position: u64, part: &'static str) -> Result<u64, FormatError> {
        let size = self.size.checked_sub(position).filter(|size| *size > 0);
        size.ok_or(FormatError::BeyondEnd {
            part,
            position,
            file_size: self.size,
        })
    }

    /// Fills `buffer` with the bytes at `position`.
    ///
    /// # Errors
    ///
    /// Fails if the file ends before, or if the host cannot read it.
    pub(crate) fn read_into(
        &self,
        position: u64,
        buffer: &mut [u8],
        part: &'static str,
    ) -> Result<(), FormatError> {
        self.check_range(position, buffer.len(), part)?;
        let result = match self.page_cache {
            PageCache::Used => self.file.read_exact_at(buffer, position),
            PageCache::Bypassed => kiln_direct_io::read_exact_at(self.file, buffer, position),
        };
        result.map_err(|source| read_error(source, position, part))
    }

    /// Returns `size` bytes at `position`. The function allocates memory only if the file contains
    /// this number of bytes.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::read_into`].
    pub(crate) fn read_bytes(
        &self,
        position: u64,
        size: usize,
        part: &'static str,
    ) -> Result<Vec<u8>, FormatError> {
        self.check_range(position, size, part)?;
        let mut bytes = vec![0; size];
        self.read_into(position, &mut bytes, part)?;
        Ok(bytes)
    }

    /// Fills `array` with the structures at `position`.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::read_into`].
    pub(crate) fn read_array<T: FromBytes + IntoBytes>(
        &self,
        position: u64,
        array: &mut [T],
        part: &'static str,
    ) -> Result<(), FormatError> {
        self.read_into(position, array.as_mut_bytes(), part)
    }

    /// Returns the structure at `position`.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::read_into`].
    pub(crate) fn read<T: FromBytes + IntoBytes>(
        &self,
        position: u64,
        part: &'static str,
    ) -> Result<T, FormatError> {
        let mut structure = T::new_zeroed();
        self.read_into(position, structure.as_mut_bytes(), part)?;
        Ok(structure)
    }

    /// Checks that the file contains `size` bytes at `position`.
    fn check_range(
        &self,
        position: u64,
        size: usize,
        part: &'static str,
    ) -> Result<(), FormatError> {
        let end = u64::try_from(size)
            .ok()
            .and_then(|size| position.checked_add(size));
        if end.is_some_and(|end| end <= self.size) {
            return Ok(());
        }
        Err(FormatError::BeyondEnd {
            part,
            position,
            file_size: self.size,
        })
    }
}

/// Returns the error for a failed read.
fn read_error(source: io::Error, position: u64, part: &'static str) -> FormatError {
    FormatError::Read {
        part,
        position,
        source,
    }
}
