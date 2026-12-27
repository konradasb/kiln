//! Access to the parts of an image, which are named by their digests.

use std::io::{self, Read};

use crate::digest::Digest;
use crate::error::ImageError;
use crate::limits::MAX_DOCUMENT_SIZE;

/// A place that contains the parts of images, for example a directory.
///
/// The content does not have to be correct: whoever reads a part compares its digest.
pub trait BlobSource {
    /// A reader of a part. A conversion reads each layer in a thread of its own.
    type Reader: Read + Send;

    /// Returns a reader of the part with a digest.
    ///
    /// # Errors
    ///
    /// Fails with [`io::ErrorKind::NotFound`] if there is no such part, and otherwise if the part
    /// cannot be opened.
    fn open(&self, digest: &Digest) -> io::Result<Self::Reader>;
}

/// Opens a part of an image.
pub(crate) fn open<S: BlobSource>(source: &S, digest: &Digest) -> Result<S::Reader, ImageError> {
    source.open(digest).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound => ImageError::Missing(digest.to_string()),
        _ => ImageError::Read {
            part: digest.to_string(),
            source,
        },
    })
}

/// Reads a whole document, and checks its digest.
pub(crate) fn read_document(
    source: &impl BlobSource,
    digest: &Digest,
    name: &'static str,
) -> Result<Vec<u8>, ImageError> {
    let content = read_limited(open(source, digest)?, name)?;
    check_digest(name, digest, &Digest::of(&content))?;
    Ok(content)
}

/// Reads a whole document.
pub(crate) fn read_limited(source: impl Read, name: &'static str) -> Result<Vec<u8>, ImageError> {
    let mut content = Vec::new();
    let mut limited = source.take(MAX_DOCUMENT_SIZE.saturating_add(1));
    let result = limited.read_to_end(&mut content);
    result.map_err(|source| ImageError::Read {
        part: format!("the {name}"),
        source,
    })?;
    if limited.limit() == 0 {
        return Err(ImageError::DocumentSize(name));
    }
    Ok(content)
}

/// Compares the digest of a part with the expected one.
pub(crate) fn check_digest(
    part: &str,
    expected: &Digest,
    actual: &Digest,
) -> Result<(), ImageError> {
    if expected == actual {
        return Ok(());
    }
    Err(ImageError::WrongDigest {
        part: format!("the {part}"),
        expected: *expected,
        actual: *actual,
    })
}
