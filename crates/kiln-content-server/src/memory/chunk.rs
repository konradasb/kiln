//! The content of a chunk.

use std::fmt::{self, Debug, Formatter};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;

use rustix::fs::{MemfdFlags, memfd_create};

/// The content of a chunk of memory.
pub struct Chunk(pub(super) Content);

/// The location of the content.
pub(super) enum Content {
    /// The content starts at this offset in a file.
    File(Box<dyn AsFd + Send>, u64),
    /// The content is in the memory of this process.
    Bytes(Vec<u8>),
    /// The content consists of zeros.
    Zeros,
}

impl Chunk {
    /// Returns a chunk whose content starts at `offset` in a file. This is the fastest option,
    /// because Kiln reads the file directly.
    ///
    /// `file` can be an [`Arc<File>`](std::sync::Arc), or a type of the caller that owns an entry
    /// of a cache. It is dropped when Kiln no longer needs it. Until then, the content must not
    /// change. The file can be longer than the chunk.
    ///
    /// The VM process can read the whole file, not only the chunk. If the file is open for writing,
    /// the process receives another descriptor for reading, which requires `/proc`. The server also
    /// removes the write permissions of all users except the owner, so the file must belong to the
    /// user of the server. Otherwise the process receives this descriptor, and can change its
    /// status flags, such as `O_DIRECT`. Therefore open the file separately for each VM.
    #[must_use]
    pub fn file(file: impl AsFd + Send + 'static, offset: u64) -> Self {
        Self(Content::File(Box::new(file), offset))
    }

    /// Returns a chunk with this content, which is copied once more than with [`Self::file`]. Bytes
    /// after the end of the chunk are ignored.
    #[must_use]
    pub fn bytes(content: Vec<u8>) -> Self {
        Self(Content::Bytes(content))
    }

    /// Returns a chunk that contains only zeros.
    #[must_use]
    pub fn zeros() -> Self {
        Self(Content::Zeros)
    }
}

impl Debug for Chunk {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Content::File(_, offset) => write!(formatter, "Chunk::file(_, {offset})"),
            Content::Bytes(content) => write!(formatter, "Chunk::bytes({} bytes)", content.len()),
            Content::Zeros => write!(formatter, "Chunk::zeros()"),
        }
    }
}

/// Returns an anonymous file with this content.
pub(super) fn file_in_memory(content: &[u8]) -> io::Result<File> {
    let mut file = File::from(memfd_create("kiln-memory", MemfdFlags::CLOEXEC)?);
    file.write_all(content)?;
    Ok(file)
}
