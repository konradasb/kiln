//! The state file, which consists of a line with metadata and a line with the machine state.
//!
//! The first line contains the size and the checksum of the second one, so an incomplete file is
//! detected. The usual method, a rename of the complete file, is not available, because a confined
//! thread cannot rename files.

use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};

use kiln_error_codes::ErrorCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::format::{self, NEWEST, OLDEST};
use crate::{Checksum, Description};

/// The maximum length of the first line.
const MAX_HEADER_BYTES: u64 = 4096;

/// The maximum size of the machine state. The state of a VM with 1,000 vCPUs is much smaller.
const MAX_STATE_BYTES: u64 = 256 << 20;

/// The maximum length of the file: both lines and their line endings.
pub(crate) const MAX_FILE_BYTES: u64 = MAX_HEADER_BYTES + MAX_STATE_BYTES + 1;

/// The first line.
#[derive(Debug, Deserialize, Serialize)]
struct Header {
    /// The format version. The name of the field identifies the file type.
    #[serde(rename = "kiln_snapshot")]
    format: u32,
    /// The metadata of the snapshot.
    #[serde(flatten)]
    description: Description,
    /// The size of the second line, without its line ending.
    state_bytes: u64,
    /// The checksum of the second line, without its line ending.
    state_crc32: Checksum,
}

/// Reasons why a state file cannot be written.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum WriteError {
    /// The state is invalid, too large or not representable in JSON.
    #[error("cannot save the machine state: {0}")]
    State(String),
    /// The file cannot be written.
    #[error(transparent)]
    File(#[from] io::Error),
}

/// Reasons why a state file cannot be read.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ReadError {
    /// The file cannot be read.
    #[error(transparent)]
    File(#[from] io::Error),
    /// The file has another type.
    #[error("the file is not the state of a snapshot: {0}")]
    NotASnapshot(String),
    /// The format is newer than this version of Kiln.
    #[error(
        "the snapshot of Kiln {kiln} has format {format}, but this version supports \
         only formats up to {NEWEST}"
    )]
    TooNew {
        /// The format version of the snapshot.
        format: u32,
        /// The version of Kiln that wrote the snapshot.
        kiln: String,
    },
    /// This version of Kiln does not support the old format any more.
    #[error(
        "the snapshot of Kiln {kiln} has format {format}, but this version supports \
         only formats from {OLDEST}"
    )]
    TooOld {
        /// The format version of the snapshot.
        format: u32,
        /// The version of Kiln that wrote the snapshot.
        kiln: String,
    },
    /// The file is incomplete, or was modified.
    #[error("the snapshot is incomplete or damaged: {0}")]
    Damaged(&'static str),
    /// The file is intact, but its content violates the format.
    #[error("the snapshot state is invalid: {0}")]
    InvalidState(String),
}

impl ReadError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::File(_) | Self::NotASnapshot(_) => ErrorCode::SnapshotNotRead,
            Self::TooNew { .. } | Self::TooOld { .. } => ErrorCode::SnapshotFormatNotSupported,
            Self::Damaged(_) => ErrorCode::SnapshotDamaged,
            Self::InvalidState(_) => ErrorCode::StateNotRestorable,
        }
    }
}

/// Writes the state file of a snapshot. All other files of the snapshot must be durable already.
/// The caller is responsible for the sync of this file.
///
/// # Errors
///
/// Fails if the state is invalid, or if the file cannot be written.
pub fn write_state(
    file: &mut impl Write,
    description: &Description,
    state: &impl Serialize,
) -> Result<(), WriteError> {
    let invalid = |error: serde_json::Error| WriteError::State(error.to_string());
    if let Some(contradiction) = description.contradiction() {
        return Err(WriteError::State(contradiction.to_owned()));
    }
    let state = serde_json::to_vec(state).map_err(invalid)?;
    let state_bytes = u64::try_from(state.len()).unwrap_or(u64::MAX);
    if state_bytes > MAX_STATE_BYTES {
        return Err(WriteError::State(format!(
            "its size of {state_bytes} bytes exceeds the limit of {MAX_STATE_BYTES} bytes"
        )));
    }
    let header = Header {
        format: NEWEST,
        description: description.clone(),
        state_bytes,
        state_crc32: Checksum::of(&state),
    };
    let header = serde_json::to_vec(&header).map_err(invalid)?;
    for part in [&header[..], b"\n", &state, b"\n"] {
        file.write_all(part)?;
    }
    Ok(file.flush()?)
}

/// Reads the metadata of a snapshot in any format. This function does not read the machine state,
/// which may be damaged or in an unsupported format.
///
/// # Errors
///
/// Fails if the file is not the state file of a snapshot.
pub fn read_description(file: impl Read) -> Result<Description, ReadError> {
    let mut file = BufReader::new(file);
    Ok(read_header(&mut file)?.description)
}

/// Reads the machine state of a snapshot, and converts it to the newest format. The values are not
/// validated: the caller must check them during the restore.
///
/// # Errors
///
/// Fails if the file is damaged, or if this version does not support the format.
pub fn read_state<S: DeserializeOwned>(file: impl Read) -> Result<(Description, S), ReadError> {
    let mut file = BufReader::new(file);
    let header = read_header(&mut file)?;
    let Header {
        format,
        description,
        ..
    } = header;
    let kiln = description.kiln.clone();
    if format > NEWEST {
        return Err(ReadError::TooNew { format, kiln });
    }
    if format < OLDEST {
        return Err(ReadError::TooOld { format, kiln });
    }
    if let Some(contradiction) = description.contradiction() {
        return Err(ReadError::InvalidState(contradiction.to_owned()));
    }
    let state = read_body(&mut file, header.state_bytes, header.state_crc32)?;
    let invalid = |error: serde_json::Error| ReadError::InvalidState(error.to_string());
    let state = if format == NEWEST {
        state
    } else {
        let state = serde_json::from_slice(&state).map_err(invalid)?;
        let state = format::upgrade(state, format).map_err(ReadError::InvalidState)?;
        // Deserialising directly from the JSON tree would instantiate all deserialisers a second
        // time, which adds 0.3 MB to the binary.
        serde_json::to_vec(&state).map_err(invalid)?
    };
    let state = serde_json::from_slice(&state).map_err(invalid)?;
    Ok((description, state))
}

/// Reads the first line.
fn read_header(file: &mut impl BufRead) -> Result<Header, ReadError> {
    let mut line = Vec::new();
    let mut beginning = file.take(MAX_HEADER_BYTES);
    beginning.read_until(b'\n', &mut line)?;
    if line.is_empty() {
        // A crash directly after the creation of the file leaves it empty.
        return Err(ReadError::Damaged("the state file is empty"));
    }
    if line.pop() != Some(b'\n') {
        return Err(ReadError::NotASnapshot(
            "the first line is not terminated".to_owned(),
        ));
    }
    let header = serde_json::from_slice(&line);
    header.map_err(|error| ReadError::NotASnapshot(error.to_string()))
}

/// Reads and verifies the second line.
fn read_body(file: &mut impl Read, size: u64, checksum: Checksum) -> Result<Vec<u8>, ReadError> {
    if size > MAX_STATE_BYTES {
        return Err(ReadError::Damaged(
            "the size of the state exceeds the limit",
        ));
    }
    // The size is untrusted, so the buffer grows with the actual data.
    let mut state = Vec::new();
    file.take(size).read_to_end(&mut state)?;
    let mut end = [0];
    match file.read_exact(&mut end) {
        Ok(()) if end == *b"\n" => {}
        Ok(()) => return Err(ReadError::Damaged("the state is longer than specified")),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => {
            return Err(ReadError::Damaged("the state file is truncated"));
        }
        Err(error) => return Err(error.into()),
    }
    if Checksum::of(&state) != checksum {
        return Err(ReadError::Damaged(
            "the checksum of the state does not match",
        ));
    }
    match file.read(&mut end)? {
        0 => Ok(state),
        _ => Err(ReadError::Damaged(
            "the state file contains data after the state",
        )),
    }
}

#[cfg(test)]
mod tests;
