//! Errors of the decoder.

use std::io;

use kiln_unified_kernel::UnifiedKernelError;
use kiln_units::ByteSize;
use thiserror::Error;

/// Reasons why a kernel cannot be found in its file or decoded.
#[derive(Debug, Error)]
pub enum DecodeError {
    /// The file could not be read.
    #[error("cannot read the kernel: {source}")]
    Read {
        /// The I/O error.
        source: io::Error,
    },
    /// The destination has failed.
    #[error("cannot store the decompressed kernel: {source}")]
    Store {
        /// The error of the destination.
        source: io::Error,
    },
    /// The compression format is not supported.
    #[error("the kernel is compressed with {compression}, which is not supported")]
    UnsupportedCompression {
        /// The name of the format.
        compression: String,
    },
    /// The file violates the rules of its format.
    #[error("the file is invalid: {problem}")]
    Invalid {
        /// The violated rule.
        problem: &'static str,
    },
    /// The kernel or its compressed data is larger than the caller permits.
    #[error("the kernel is larger than {limit}")]
    TooLarge {
        /// The maximum size.
        limit: ByteSize,
    },
}

/// The error for compressed data that violates its format. It has no size, unlike [`DecodeError`],
/// which would slow down the functions that decode a few bits.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Corrupt;

impl From<Corrupt> for DecodeError {
    fn from(Corrupt: Corrupt) -> Self {
        Self::Invalid {
            problem: "its compressed data is corrupt",
        }
    }
}

impl From<UnifiedKernelError> for DecodeError {
    fn from(error: UnifiedKernelError) -> Self {
        match error {
            UnifiedKernelError::Read { source } => Self::Read { source },
            UnifiedKernelError::Invalid { problem } => Self::Invalid { problem },
        }
    }
}

/// Converts the error of a read from the file.
impl From<io::Error> for DecodeError {
    fn from(source: io::Error) -> Self {
        if source.kind() == io::ErrorKind::UnexpectedEof {
            return Self::Invalid {
                problem: "its compressed data is incomplete",
            };
        }
        Self::Read { source }
    }
}
