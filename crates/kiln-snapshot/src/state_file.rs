//! The state file, which consists of a line with metadata and a line with the machine state.
//!
//! The first line contains the size and the checksum of the second one, so an incomplete file is
//! detected. The usual method, a rename of the complete file, is not available, because a confined
//! thread cannot rename files.
//!
//! The last field of the first line is a checksum of the line itself. A restore reads only this
//! line of an ancestor, so the line is verified without the second one. The checksum is a field,
//! because the releases before it ignore unknown fields, and must still find the format version.

use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};

use kiln_error_codes::ErrorCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::format::{self, NEWEST, OLDEST};
use crate::{Checksum, Description};

/// The maximum length of the first line. A VM has fewer than 32 disks, whose IDs have at most 63
/// bytes, so its line is shorter.
const MAX_HEADER_BYTES: u64 = 4096;

/// The maximum size of the machine state. The state of a VM with 1,000 vCPUs is much smaller.
const MAX_STATE_BYTES: u64 = 256 << 20;

/// The maximum length of the file: both lines and their line endings.
pub(crate) const MAX_FILE_BYTES: u64 = MAX_HEADER_BYTES + MAX_STATE_BYTES + 1;

/// The first format whose first line has a checksum.
const FIRST_WITH_CHECKSUM: u32 = 4;

/// The text between the verified part of the first line and the digits of its checksum.
const BEFORE_CHECKSUM: &[u8] = br#","description_crc32":""#;

/// The text after the digits.
const AFTER_CHECKSUM: &[u8] = br#""}"#;

/// The first line, without its own checksum.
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
    let header = with_checksum(serde_json::to_vec(&header).map_err(invalid)?);
    if u64::try_from(header.len()).unwrap_or(u64::MAX) >= MAX_HEADER_BYTES {
        return Err(WriteError::State(format!(
            "its description exceeds the limit of {MAX_HEADER_BYTES} bytes"
        )));
    }
    for part in [&header[..], b"\n", &state, b"\n"] {
        file.write_all(part)?;
    }
    Ok(file.flush()?)
}

/// Adds the checksum to the first line, as its last field.
fn with_checksum(mut header: Vec<u8>) -> Vec<u8> {
    // The closing brace of the object.
    header.pop();
    let checksum = Checksum::of(&header).to_string();
    header.extend([BEFORE_CHECKSUM, checksum.as_bytes(), AFTER_CHECKSUM].concat());
    header
}

/// Divides the first line into the verified part and its checksum, if it ends with one.
fn split_checksum(header: &[u8]) -> Option<(&[u8], Checksum)> {
    let header = header.strip_suffix(AFTER_CHECKSUM)?;
    let (header, digits) = header.split_last_chunk::<{ Checksum::DIGITS }>()?;
    let checksum = str::from_utf8(digits).ok()?.parse().ok()?;
    Some((header.strip_suffix(BEFORE_CHECKSUM)?, checksum))
}

/// Reads the metadata of a snapshot in any format, and verifies its checksum, if it has one. This
/// function does not read the machine state, which may be damaged or in an unsupported format.
///
/// # Errors
///
/// Fails if the file is not the state file of a snapshot, or if its first line is damaged.
pub fn read_description(file: impl Read) -> Result<Description, ReadError> {
    let mut file = BufReader::new(file);
    Ok(read_header(&mut file)?.description)
}

/// Returns whether a state file in any format was written up to its end. Neither the checksum of
/// the machine state nor the state itself is verified.
///
/// # Errors
///
/// Fails if the file cannot be read.
pub fn is_complete_state(file: impl Read) -> io::Result<bool> {
    let mut file = BufReader::new(file);
    let header = match read_header(&mut file) {
        Ok(header) => header,
        Err(ReadError::File(error)) => return Err(error),
        Err(_) => return Ok(false),
    };
    // The size is untrusted, so the buffer has a fixed size. `io::copy` could make system calls
    // that a confined thread is not allowed to make.
    let mut buffer = [0; 4096];
    let mut left = header.state_bytes;
    while left > 0 {
        let part = usize::try_from(left).map_or(buffer.len(), |left| left.min(buffer.len()));
        let part = &mut buffer[..part];
        if !read_whole(&mut file, part)? {
            return Ok(false);
        }
        left = left.saturating_sub(u64::try_from(part.len()).unwrap_or(left));
    }
    // The line ending is the last byte of the file.
    let mut end = [0];
    Ok(read_whole(&mut file, &mut end)? && end == *b"\n")
}

/// Fills the buffer. Returns false if the file ends before.
fn read_whole(file: &mut impl Read, buffer: &mut [u8]) -> io::Result<bool> {
    match file.read_exact(buffer) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

/// The verified text of a machine state in the newest format. Its values are not validated.
#[derive(Debug)]
pub struct StateText(Vec<u8>);

impl StateText {
    /// Parses the machine state. The values are not validated: the caller must check them during
    /// the restore.
    ///
    /// # Errors
    ///
    /// Fails if the text is not a state of this type.
    pub fn parse<S: DeserializeOwned>(&self) -> Result<S, ReadError> {
        let state = serde_json::from_slice(&self.0);
        state.map_err(|error| ReadError::InvalidState(error.to_string()))
    }
}

/// Reads the machine state of a snapshot, and converts it to the newest format. The caller can
/// check the description before it parses the state, whose fields depend on the architecture.
///
/// # Errors
///
/// Fails if the file is damaged, or if this version does not support the format.
pub fn read_state_text(file: impl Read) -> Result<(Description, StateText), ReadError> {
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
    let state = format::upgrade(state, format).map_err(ReadError::InvalidState)?;
    Ok((description, StateText(state)))
}

/// Reads and parses the machine state of a snapshot. See [`read_state_text`] and
/// [`StateText::parse`].
///
/// # Errors
///
/// Fails if the file is damaged, if this version does not support the format, or if the state has
/// another type.
pub fn read_state<S: DeserializeOwned>(file: impl Read) -> Result<(Description, S), ReadError> {
    let (description, state) = read_state_text(file)?;
    Ok((description, state.parse()?))
}

/// Reads and verifies the first line.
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
    let checksum = split_checksum(&line);
    // The number of the format is not reliable before this check.
    if checksum.is_some_and(|(header, checksum)| Checksum::of(header) != checksum) {
        return Err(ReadError::Damaged(
            "the checksum of the description does not match",
        ));
    }
    let header = serde_json::from_slice(&line);
    let header: Header = header.map_err(|error| ReadError::NotASnapshot(error.to_string()))?;
    if header.format >= FIRST_WITH_CHECKSUM && checksum.is_none() {
        return Err(ReadError::Damaged("the description has no valid checksum"));
    }
    Ok(header)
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
    if !read_whole(file, &mut end)? {
        return Err(ReadError::Damaged("the state file is truncated"));
    }
    if end != *b"\n" {
        return Err(ReadError::Damaged("the state is longer than specified"));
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
