//! The files in which distributions ship their kernels.
//!
//! A file has up to two layers around the compressed kernel, in this order:
//!
//! 1. An EFI program with a section `.linux`. Ubuntu uses it to choose a device tree for the
//!    machine, and unified kernel images have the same section. See `kiln-unified-kernel`.
//! 2. An EFI program that decompresses the kernel, which Linux calls `zboot`. Its header contains
//!    the position and the format of the compressed data.
//!
//! The order is fixed, so a file cannot cause a deep recursion.

use std::fs::File;

use kiln_unified_kernel::{FilePart, UnifiedKernel};

use crate::error::Corrupt;
use crate::{CompressedKernel, Compression, DecodeError, HEADER_SIZE};

/// The magic number of an `Image`, and its offset.
pub(crate) const IMAGE_MAGIC: (usize, &[u8]) = (56, b"ARM\x64");

/// The magic number at the start of an EFI program.
const PROGRAM_MAGIC: &[u8] = b"MZ";

/// The magic number of `zboot`, and its offset.
const ZBOOT_MAGIC: (usize, &[u8]) = (4, b"zimg");

/// The magic numbers of compressed files, with the names of their formats.
const COMPRESSED_FILES: [(&[u8], &str); 7] = [
    (&[0x1f, 0x8b], "gzip"),
    (&[0x28, 0xb5, 0x2f, 0xfd], "zstd"),
    (&[0xfd, b'7', b'z', b'X', b'Z', 0], "xz"),
    (b"BZh", "bzip2"),
    (&[0x5d, 0, 0], "lzma"),
    (&[0x89, b'L', b'Z', b'O'], "lzo"),
    (&[0x02, 0x21, 0x4c, 0x18], "lz4"),
];

/// A kernel in its file.
#[derive(Clone, Copy, Debug)]
pub enum Kernel<'file> {
    /// An uncompressed `Image`.
    Image(FilePart<'file>),
    /// A compressed kernel.
    Compressed(CompressedKernel<'file>),
}

/// Finds the kernel in a file. Returns `None` if the file is in an unknown format.
///
/// # Errors
///
/// Fails if the file cannot be read, if it is invalid, or if its compression is not supported.
pub fn find(file: &File) -> Result<Option<Kernel<'_>>, DecodeError> {
    let file = FilePart::whole(file).map_err(|source| DecodeError::Read { source })?;
    if let Some(kernel) = identify(file)? {
        return Ok(Some(kernel));
    }
    match UnifiedKernel::find(file)? {
        Some(image) => identify(image.kernel()),
        None => Ok(None),
    }
}

/// Identifies a kernel by its first bytes.
fn identify(file: FilePart<'_>) -> Result<Option<Kernel<'_>>, DecodeError> {
    let Some(header) = file.read::<HEADER_SIZE>(0)? else {
        return Ok(None);
    };
    let has = |(offset, magic): (usize, &[u8])| {
        let rest = header.get(offset..);
        rest.is_some_and(|rest| rest.starts_with(magic))
    };
    if has(IMAGE_MAGIC) {
        return Ok(Some(Kernel::Image(file)));
    }
    let (data, name) = if header.starts_with(PROGRAM_MAGIC) && has(ZBOOT_MAGIC) {
        compressed_data(&file, &header)?
    } else {
        let mut formats = COMPRESSED_FILES.into_iter();
        let Some((_, name)) = formats.find(|(magic, _)| header.starts_with(magic)) else {
            return Ok(None);
        };
        (file, name.to_owned())
    };
    let compression = match name.as_str() {
        "gzip" => Compression::Gzip,
        // Linux 6.12 and earlier writes the name of its build step, which includes the level.
        "zstd" | "zstd22" => Compression::Zstandard,
        _ => return Err(DecodeError::UnsupportedCompression { compression: name }),
    };
    Ok(Some(Kernel::Compressed(CompressedKernel {
        data,
        compression,
    })))
}

/// Returns the compressed data of a `zboot` program, and the name of its format.
///
/// | Offset | Content |
/// |---|---|
/// | 8 | The offset of the compressed data |
/// | 12 | The size of the compressed data |
/// | 24 | The name of the format, up to a zero byte |
fn compressed_data<'file>(
    file: &FilePart<'file>,
    header: &[u8; HEADER_SIZE],
) -> Result<(FilePart<'file>, String), DecodeError> {
    let [_, _, offset, size, _, _, name @ ..] = header.as_chunks().0 else {
        return Err(Corrupt.into());
    };
    let data = file.part(u32::from_le_bytes(*offset), u32::from_le_bytes(*size));
    let data = data.ok_or(DecodeError::Invalid {
        problem: "its compressed data is out of bounds",
    })?;
    let name = name.as_flattened().iter().take(32);
    let name = name.take_while(|byte| byte.is_ascii_alphanumeric());
    let name: String = name.map(|byte| char::from(*byte)).collect();
    Ok(match name.as_str() {
        "" => (data, "an unknown format".to_owned()),
        _ => (data, name),
    })
}
