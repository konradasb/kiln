//! The messages of the protocol.
//!
//! Unknown fields are ignored, so that later versions can add fields. Unknown messages are errors.

use serde::{Deserialize, Serialize};

use crate::VERSION;

/// A range of a disk.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Part {
    /// The start of the range, in bytes.
    pub position: u64,
    /// The size of the range, in bytes.
    pub size: u64,
}

/// The error of a peer that cannot continue.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Failure {
    /// The error message for the user.
    pub message: String,
}

/// A message from Kiln.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum KilnMessage {
    /// The first message.
    Hello {
        /// The supported protocol versions.
        versions: Vec<u32>,
        /// The name of the image.
        image: String,
    },
    /// The guest is waiting for this range.
    Want(Part),
    /// Kiln cannot continue.
    Failed(Failure),
}

impl KilnMessage {
    /// Returns the first message, which requests the image with this name.
    #[must_use]
    pub fn hello(image: &str) -> Self {
        Self::Hello {
            versions: vec![VERSION],
            image: image.to_owned(),
        }
    }
}

/// A message from the server.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServerMessage {
    /// The reply to `hello`. The cache file is attached to this message.
    Welcome {
        /// The selected protocol version.
        version: u32,
        /// The size of the disk.
        disk_bytes: u64,
        /// The size of a piece.
        piece_bytes: u64,
    },
    /// The cache file contains this range, and its content is final.
    Ready(Part),
    /// The server cannot fetch a range.
    Unavailable {
        /// The start of the range.
        position: u64,
        /// The size of the range.
        size: u64,
        /// The error message for the user.
        message: String,
    },
    /// The server cannot continue.
    Failed(Failure),
}
