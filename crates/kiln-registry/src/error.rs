//! Errors of registries.

use std::fmt::{self, Display, Formatter};

use kiln_error_codes::ErrorCode;
use kiln_oci_image::{Digest, ImageError};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The reason why an image cannot be downloaded. The texts can contain characters from a server that
/// change a terminal, so a program must escape them.
///
/// The error is serializable, because a confined process reports it to its parent.
#[derive(Clone, Debug, Deserialize, Eq, Error, PartialEq, Serialize)]
#[non_exhaustive]
pub enum RegistryError {
    /// The registry has no such image.
    #[error("the registry {registry} has no image `{name}`")]
    NotFound {
        /// The host of the registry.
        registry: String,
        /// The name of the image.
        name: String,
    },
    /// The registry requires other credentials. Many registries also respond like this if the image does
    /// not exist.
    #[error("the registry {registry} denies access to `{name}`{}", Reason(reason))]
    AccessDenied {
        /// The host of the registry.
        registry: String,
        /// The name of the image.
        name: String,
        /// The text of the registry, which can be empty.
        reason: String,
    },
    /// The user has sent too many requests.
    #[error(
        "the registry {registry} accepts no more requests for now{}",
        Reason(reason)
    )]
    RateLimit {
        /// The host of the registry.
        registry: String,
        /// The text of the registry, which can be empty.
        reason: String,
    },
    /// There is no connection to a server, or it has failed repeatedly.
    #[error("cannot reach {host}: {reason}")]
    NotReachable {
        /// The host of the server.
        host: String,
        /// The cause.
        reason: String,
    },
    /// The content does not have the digest that identifies it.
    #[error(
        "the registry has sent wrong content for {part}: its digest is {actual}, and not {expected}"
    )]
    WrongDigest {
        /// The part of the image.
        part: String,
        /// The digest that identifies the part.
        expected: Digest,
        /// The digest of the content.
        actual: Digest,
    },
    /// A server does not follow the protocol, or has failed repeatedly.
    #[error("unexpected response from {host}: {reason}")]
    Response {
        /// The host of the server.
        host: String,
        /// The problem.
        reason: String,
    },
    /// The image does not support the architecture of the host.
    #[error("{0}")]
    Platform(String),
    /// The image is invalid.
    #[error("{0}")]
    Image(String),
    /// A layer cannot be written to its file.
    #[error("cannot write the layer: {0}")]
    Storage(String),
}

impl RegistryError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound { .. } => ErrorCode::ContainerImageNotFound,
            Self::AccessDenied { .. } => ErrorCode::RegistryAccessDenied,
            Self::RateLimit { .. } => ErrorCode::RegistryRateLimit,
            Self::NotReachable { .. } => ErrorCode::RegistryNotReachable,
            Self::WrongDigest { .. } => ErrorCode::RegistryContentWrong,
            Self::Response { .. } => ErrorCode::RegistryResponse,
            Self::Platform(_) => ErrorCode::ContainerImagePlatform,
            Self::Image(_) => ErrorCode::ContainerImageNotUsable,
            Self::Storage(_) => ErrorCode::ImageStoreNotUsable,
        }
    }
}

impl From<ImageError> for RegistryError {
    fn from(error: ImageError) -> Self {
        match error {
            ImageError::Platform { .. } => Self::Platform(error.to_string()),
            _ => Self::Image(error.to_string()),
        }
    }
}

/// The end of a message, with the text of a registry if there is one.
struct Reason<'text>(&'text str);

impl Display for Reason<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return Ok(());
        }
        write!(formatter, ": {}", self.0)
    }
}

/// A failed attempt.
#[derive(Clone, Debug)]
pub(crate) struct Failure {
    /// The error for the user, if there is no further attempt.
    pub(crate) error: RegistryError,
    /// What another attempt could change.
    pub(crate) cause: Cause,
}

/// The cause of a failed attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Cause {
    /// There was no connection. The user probably has no network, or the name is wrong.
    Connection,
    /// The connection has ended early, or the server has reported a temporary problem.
    Interruption,
    /// The server has given its final answer.
    Final,
}

impl Failure {
    /// Returns the failure for a server that does not follow the protocol.
    pub(crate) fn response(host: &str, reason: impl Into<String>) -> Self {
        RegistryError::Response {
            host: host.to_owned(),
            reason: reason.into(),
        }
        .into()
    }

    /// Returns the failure for a connection that has ended early.
    pub(crate) fn interruption(host: &str, error: &std::io::Error) -> Self {
        Self {
            error: RegistryError::NotReachable {
                host: host.to_owned(),
                reason: error.to_string(),
            },
            cause: Cause::Interruption,
        }
    }
}

impl From<RegistryError> for Failure {
    fn from(error: RegistryError) -> Self {
        Self {
            error,
            cause: Cause::Final,
        }
    }
}

impl From<ImageError> for Failure {
    fn from(error: ImageError) -> Self {
        RegistryError::from(error).into()
    }
}
