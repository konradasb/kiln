//! Errors of the store.

use std::io;
use std::path::{Path, PathBuf};

use kiln_error_codes::ErrorCode;
use kiln_oci_image::{Digest, ImageError};
use kiln_registry::RegistryError;
use rustix::io::Errno;
use thiserror::Error;

use crate::process::{CPU_TIME, MEMORY};

/// The reason why an operation on the store has failed. The text can contain characters from an
/// image that change a terminal.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum StoreError {
    /// The location of the store is unknown.
    #[error("the directory for images is unknown, because `HOME` is not set")]
    NoHome,
    /// A file of the store cannot be used.
    #[error("cannot use {}: {source}", path.display())]
    Files {
        /// The file or directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The names of the images cannot be read.
    #[error("the file with the names of the images, {}, is damaged: {source}", path.display())]
    Names {
        /// The file.
        path: PathBuf,
        /// The cause.
        source: serde_json::Error,
    },
    /// The file or directory with the image cannot be opened.
    #[error("cannot open the image {}: {source}", path.display())]
    Source {
        /// The path from the user.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The image is invalid or not supported.
    #[error(transparent)]
    Image(#[from] ImageError),
    /// The requested name has the digest of another image.
    #[error("the image cannot have the name `{name}`, because its digest is {digest}")]
    OtherDigest {
        /// The name.
        name: String,
        /// The digest of the image.
        digest: Digest,
    },
    /// The image cannot be downloaded.
    #[error(transparent)]
    Registry(#[from] RegistryError),
    /// The confined process has refused the image, for this reason.
    #[error("{0}")]
    Refused(String),
    /// The confined process could not write its file, for this reason.
    #[error("{0}")]
    NotWritten(String),
    /// The conversion took too long.
    #[error(
        "the conversion of the image needs more than {} minutes of CPU time",
        CPU_TIME.as_secs() / 60
    )]
    TooLong,
    /// The conversion used too much memory. Only macOS reports this: on Linux, an allocation above
    /// the limit fails, and the process crashes.
    #[error("the process that reads the image needs more than {MEMORY} of memory")]
    TooMuchMemory,
    /// The confined process was killed by the host or by a user.
    #[error("the process that reads the image was killed, possibly because the host lacks memory")]
    Killed,
    /// The confined process has ended without a result. The image may have exploited a bug.
    #[error(
        "the process that reads the image has crashed ({end}{}{message}). The image may be \
         malicious, or need more than {MEMORY} of memory",
        if message.is_empty() { "" } else { ": " }
    )]
    Crashed {
        /// The signal that has ended the process.
        end: String,
        /// The report of the process, which can be empty.
        message: String,
    },
    /// The host cannot create or confine the process.
    #[error("cannot start the process that reads the image: {0}")]
    Process(io::Error),
    /// The caller has cancelled the operation.
    #[error("the command was cancelled")]
    Cancelled,
    /// The store does not contain the image.
    #[error("the store has no image `{0}`")]
    NotFound(String),
    /// The start of a digest matches several images.
    #[error("`{0}` is ambiguous: the digests of several images start with it")]
    Ambiguous(String),
    /// A VM uses the image.
    #[error("the image `{image}` is in use by {user}")]
    InUse {
        /// The name or the digest of the image.
        image: String,
        /// Who uses it, such as a VM with its name.
        user: String,
    },
}

impl StoreError {
    /// Returns a function that adds the path of a file in the store to an error.
    pub(crate) fn about(path: &Path) -> impl Fn(io::Error) -> Self {
        |source| Self::Files {
            path: path.to_owned(),
            source,
        }
    }

    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Files { source, .. } | Self::Image(ImageError::Read { source, .. })
                if is_file_limit(source) =>
            {
                ErrorCode::HostExhausted
            }
            Self::NoHome | Self::Files { .. } | Self::Names { .. } | Self::NotWritten(_) => {
                ErrorCode::ImageStoreNotUsable
            }
            Self::Image(error) if error.is_storage_failure() => ErrorCode::ImageStoreNotUsable,
            Self::Image(ImageError::Platform { .. }) => ErrorCode::ContainerImagePlatform,
            Self::Registry(error) => error.code(),
            Self::Source { .. }
            | Self::Image(_)
            | Self::OtherDigest { .. }
            | Self::Refused(_)
            | Self::TooLong
            | Self::TooMuchMemory
            | Self::Crashed { .. }
            | Self::Cancelled => ErrorCode::ContainerImageNotUsable,
            Self::Killed | Self::Process(_) => ErrorCode::HostExhausted,
            Self::NotFound(_) | Self::Ambiguous(_) => ErrorCode::ContainerImageNotFound,
            Self::InUse { .. } => ErrorCode::ContainerImageInUse,
        }
    }

    /// Returns the fix, if there is a more specific one than on the page of the code.
    #[must_use]
    pub fn fix(&self) -> Option<&'static str> {
        match self {
            Self::NoHome => Some("set `KILN_IMAGES` to a directory for images"),
            Self::Image(ImageError::SeveralImages(_) | ImageError::NoSuchImage { .. }) => {
                Some("choose one of them with `--select`")
            }
            Self::Names { .. } => {
                Some("remove this file, and pull or import the images again to restore their names")
            }
            Self::Files { source, .. } if !is_full(source) => None,
            Self::Files { .. }
            | Self::NotWritten(_)
            | Self::Registry(RegistryError::Storage(_)) => {
                Some("free some storage, or set `KILN_IMAGES` to a directory on another disk")
            }
            Self::OtherDigest { .. } => Some("use a name without a digest"),
            Self::NotFound(_) => Some("list the images with `kiln image list`"),
            Self::Ambiguous(_) => Some("use more digits of the digest"),
            Self::InUse { .. } => Some("remove the VM first, for example with `kiln rm`"),
            _ => None,
        }
    }
}

/// Returns whether the process or the host has too many open files.
fn is_file_limit(error: &io::Error) -> bool {
    let error = error.raw_os_error();
    [Errno::MFILE, Errno::NFILE]
        .map(|limit| Some(limit.raw_os_error()))
        .contains(&error)
}

/// Returns whether the disk of the store is full, or the user has used their quota.
fn is_full(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the error for a file with this cause.
    fn about(cause: Errno) -> StoreError {
        StoreError::about(Path::new("/images/names.json"))(cause.into())
    }

    #[test]
    fn a_full_disk_has_a_fix() {
        for cause in [Errno::NOSPC, Errno::DQUOT] {
            let fix = about(cause).fix().unwrap();
            assert!(fix.starts_with("free some storage"), "{fix}");
        }
        assert_eq!(about(Errno::ACCESS).fix(), None);
    }

    #[test]
    fn too_many_open_files_are_a_problem_of_the_host() {
        assert_eq!(about(Errno::MFILE).code(), ErrorCode::HostExhausted);
        let error = StoreError::Image(ImageError::Read {
            part: "a layer".to_owned(),
            source: Errno::NFILE.into(),
        });
        assert_eq!(error.code(), ErrorCode::HostExhausted);
        assert_eq!(about(Errno::NOSPC).code(), ErrorCode::ImageStoreNotUsable);
    }
}
