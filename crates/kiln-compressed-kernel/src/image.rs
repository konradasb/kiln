//! The uncompressed format `Image` in memory, for programs that write it to a file.

use std::io::Read;

use kiln_units::ByteSize;

use crate::container::IMAGE_MAGIC;
use crate::{DecodeError, Kernel};

impl Kernel<'_> {
    /// Returns the kernel in the uncompressed format `Image`. Fails if it is larger than `limit`.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, if its data is invalid, or if the decompressed data is not
    /// an aarch64 kernel.
    pub fn to_image(&self, limit: ByteSize) -> Result<Vec<u8>, DecodeError> {
        let mut image = Vec::new();
        match self {
            Self::Image(part) if part.size() > limit => {
                return Err(DecodeError::TooLarge { limit });
            }
            Self::Image(part) => {
                image.resize(part.size().as_usize(), 0);
                let read = part.reader().read_exact(&mut image);
                read.map_err(|source| DecodeError::Read { source })?;
            }
            Self::Compressed(kernel) => {
                kernel.decode(&mut image, limit)?;
            }
        }
        let (offset, magic) = IMAGE_MAGIC;
        if !image
            .get(offset..)
            .is_some_and(|rest| rest.starts_with(magic))
        {
            return Err(DecodeError::Invalid {
                problem: "its decompressed data is not an aarch64 kernel",
            });
        }
        Ok(image)
    }
}
