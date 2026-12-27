//! The records of a snapshot stream.

use serde::{Deserialize, Serialize};

use crate::Checksum;

/// The first line. Later versions may add fields to it.
#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Preamble {
    /// The version of the stream format. The name of the field identifies the stream type.
    #[serde(rename = "kiln_snapshot_stream")]
    pub(super) format: u32,
}

/// Every line after the first.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Record {
    /// The start of a file.
    File {
        /// The name of the file in a snapshot directory.
        name: String,
        /// The length of the file.
        bytes: u64,
    },
    /// Content of the current file, which follows the line.
    Data {
        /// The position of the content in the file.
        position: u64,
        /// The length of the content.
        bytes: u64,
    },
    /// The end of the stream.
    End {
        /// The checksum of everything before this line.
        crc32: Checksum,
    },
}
