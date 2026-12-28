//! Parts of a file.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::os::unix::fs::FileExt;

use kiln_units::ByteSize;

/// The size of the read buffer.
const BUFFER: usize = 64 << 10;

/// A part of a file.
#[derive(Clone, Copy, Debug)]
pub struct FilePart<'file> {
    /// The file.
    file: &'file File,
    /// The position of the part in the file.
    position: u64,
    /// The size of the part.
    size: u64,
}

impl<'file> FilePart<'file> {
    /// Returns the complete file.
    ///
    /// # Errors
    ///
    /// Fails if the size of the file cannot be determined.
    pub fn whole(file: &'file File) -> io::Result<Self> {
        Ok(Self {
            file,
            position: 0,
            size: file.metadata()?.len(),
        })
    }

    /// Returns the file that contains the part.
    #[must_use]
    pub fn file(&self) -> &'file File {
        self.file
    }

    /// Returns the position in the file.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Returns the size.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        ByteSize::from_bytes(self.size)
    }

    /// Returns a part of this part, or `None` if it is out of bounds.
    #[must_use]
    pub fn part(&self, offset: u32, size: u32) -> Option<Self> {
        let (offset, size) = (u64::from(offset), u64::from(size));
        let end = offset.checked_add(size)?;
        (end <= self.size).then_some(Self {
            position: self.position.checked_add(offset)?,
            size,
            ..*self
        })
    }

    /// Reads bytes at an offset. Returns `None` if they are out of bounds.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read.
    pub fn read<const COUNT: usize>(&self, offset: u64) -> io::Result<Option<[u8; COUNT]>> {
        let left = self.size.saturating_sub(offset);
        if ByteSize::from_bytes(left) < ByteSize::from_usize(COUNT) {
            return Ok(None);
        }
        let mut bytes = [0; COUNT];
        let position = self.position.saturating_add(offset);
        self.file.read_exact_at(&mut bytes, position)?;
        Ok(Some(bytes))
    }

    /// Returns a reader that begins at the start of this part.
    #[must_use]
    pub fn reader(self) -> BufReader<impl Read> {
        BufReader::with_capacity(BUFFER, Reader(self))
    }
}

/// A reader for the unread rest of a part. It does not use the position of the file, which other
/// owners of the file may change.
struct Reader<'file>(FilePart<'file>);

impl Read for Reader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let rest = &mut self.0;
        let length = ByteSize::from_bytes(rest.size).as_usize().min(buffer.len());
        let read = rest
            .file
            .read_at(buffer.get_mut(..length).unwrap_or_default(), rest.position)?;
        let count = ByteSize::from_usize(read).as_u64();
        rest.position = rest.position.saturating_add(count);
        rest.size = rest.size.saturating_sub(count);
        Ok(read)
    }
}
