//! Reads a snapshot stream, and checks that it contains exactly the files listed in `state`.

use std::io::Read;
use std::ops::Range;

use super::record::{Preamble, Record};
use super::{STREAM_FORMAT, StreamError};
use crate::state_file::MAX_FILE_BYTES;
use crate::{
    CHANGED_PAGES_FILE, Description, DiskContents, MEMORY_FILE, PageSet, ReadError, RecordError,
    RecordReader, RunningChecksum, STATE_FILE, SavedDisk, read_description,
};

/// The maximum number of bytes passed to a sink at once.
const PIECE_BYTES: usize = 1 << 20;

/// A snapshot stream after its `state` was read.
#[derive(Debug)]
pub struct SnapshotStream<R> {
    /// The records after `state`.
    records: RecordReader<R, RunningChecksum>,
    /// The content of `state`.
    state: Vec<u8>,
    /// The first line of `state`.
    description: Description,
}

/// The destination for the files of a stream.
pub trait SnapshotSink {
    /// The error of the sink.
    type Error: From<StreamError>;

    /// Starts a file with this name and length. Data that is not written later is zeros.
    ///
    /// # Errors
    ///
    /// Fails if the sink cannot store the file.
    fn begin_file(&mut self, name: &str, bytes: u64) -> Result<(), Self::Error>;

    /// Stores content of the file that was started last. The content is within the length of the
    /// file, and positions increase.
    ///
    /// # Errors
    ///
    /// Fails if the sink cannot store the content.
    fn write_data(&mut self, position: u64, data: &[u8]) -> Result<(), Self::Error>;
}

/// An expected file in the stream.
struct ExpectedFile {
    /// The name of the file.
    name: String,
    /// The length of the file, if `state` determines it.
    bytes: Option<u64>,
}

impl<R: Read> SnapshotStream<R> {
    /// Reads the beginning of a stream, up to and including `state`.
    ///
    /// # Errors
    ///
    /// Fails if `input` is not a snapshot stream that this version can read.
    pub fn open(input: R) -> Result<Self, StreamError> {
        let mut records = RecordReader::new(input);
        read_preamble(&mut records)?;
        let state = read_state_file(&mut records)?;
        let description = read_description(&state[..])?;
        if let Some(contradiction) = description.contradiction() {
            return Err(ReadError::InvalidState(contradiction.to_owned()).into());
        }
        Ok(Self {
            records,
            state,
            description,
        })
    }

    /// Returns the description of the snapshot.
    #[must_use]
    pub fn description(&self) -> &Description {
        &self.description
    }

    /// Returns the content of the file `state`, for [`read_state`](crate::read_state).
    #[must_use]
    pub fn state(&self) -> &[u8] {
        &self.state
    }

    /// Passes all other files to `sink`. Only when this returns without an error is the stream
    /// known to be complete and undamaged.
    ///
    /// # Errors
    ///
    /// Fails if the stream is incomplete or damaged, or if `sink` fails.
    pub fn read_files<S: SnapshotSink>(mut self, sink: &mut S) -> Result<(), S::Error> {
        let damaged = StreamError::Damaged;
        let mut expected = expected_files(&self.description).into_iter();
        let mut piece = vec![0; PIECE_BYTES];
        // The length of the current file, and the end of the data that it has so far.
        let (mut length, mut end) = (0, 0);
        loop {
            match read_record(&mut self.records)? {
                Record::File { name, bytes } => {
                    let file = expected.next().filter(|file| file.name == name);
                    let file = file.ok_or(damaged("the stream contains an unexpected file"))?;
                    if file.bytes.is_some_and(|expected| expected != bytes) {
                        return Err(damaged("a file has the wrong length").into());
                    }
                    sink.begin_file(&name, bytes)?;
                    (length, end) = (bytes, 0);
                }
                Record::Data { position, bytes } => {
                    let next = position.checked_add(bytes);
                    let next = next.filter(|next| position >= end && *next <= length);
                    let next = next.ok_or(damaged("a block of data is out of place"))?;
                    self.read_data(position..next, &mut piece, sink)?;
                    end = next;
                }
                Record::End { .. } if expected.next().is_some() => {
                    return Err(damaged("a file is missing").into());
                }
                Record::End { .. } => return Ok(()),
            }
        }
    }

    /// Passes the data at these positions to `sink`.
    fn read_data<S: SnapshotSink>(
        &mut self,
        positions: Range<u64>,
        piece: &mut [u8],
        sink: &mut S,
    ) -> Result<(), S::Error> {
        let mut position = positions.start;
        while position < positions.end {
            let left = usize::try_from(positions.end.saturating_sub(position));
            let size = left.unwrap_or(usize::MAX).min(piece.len());
            let piece = &mut piece[..size];
            self.records.read_data(piece).map_err(StreamError::from)?;
            sink.write_data(position, piece)?;
            position = position.saturating_add(u64::try_from(size).unwrap_or(u64::MAX));
        }
        Ok(())
    }
}

/// Reads the first line.
fn read_preamble(
    records: &mut RecordReader<impl Read, RunningChecksum>,
) -> Result<(), StreamError> {
    let line = records.read_line().map_err(|error| match error {
        RecordError::Damaged(problem) => StreamError::NotAStream(problem.to_owned()),
        error => error.into(),
    })?;
    let preamble = serde_json::from_slice::<Preamble>(&line);
    let preamble = preamble.map_err(|error| StreamError::NotAStream(error.to_string()))?;
    if preamble.format > STREAM_FORMAT {
        return Err(StreamError::TooNew(preamble.format));
    }
    Ok(())
}

/// Returns whether `input` starts like a snapshot stream of any version.
#[must_use]
pub fn is_snapshot_stream(input: impl Read) -> bool {
    let preamble = read_preamble(&mut RecordReader::new(input));
    matches!(preamble, Ok(()) | Err(StreamError::TooNew(_)))
}

/// Reads the next record. The checksum in the last one is verified.
fn read_record(
    records: &mut RecordReader<impl Read, RunningChecksum>,
) -> Result<Record, StreamError> {
    let checksum = records.checksum();
    let record = records.read_record()?;
    if matches!(record, Record::End { crc32 } if crc32 != checksum) {
        return Err(StreamError::Damaged("the checksum does not match"));
    }
    Ok(record)
}

/// Reads the first file, which must be `state`.
fn read_state_file(
    records: &mut RecordReader<impl Read, RunningChecksum>,
) -> Result<Vec<u8>, StreamError> {
    let length = match read_record(records)? {
        Record::File { name, bytes } if name == STATE_FILE && bytes <= MAX_FILE_BYTES => bytes,
        _ => {
            return Err(StreamError::Damaged(
                "the stream does not start with the state",
            ));
        }
    };
    let length = usize::try_from(length).unwrap_or(usize::MAX);
    let mut state = Vec::new();
    while state.len() < length {
        let start = state.len();
        let bytes = match read_record(records)? {
            Record::Data { position, bytes } if usize::try_from(position) == Ok(start) => bytes,
            _ => return Err(StreamError::Damaged("the state has a gap")),
        };
        let end = usize::try_from(bytes).ok();
        let end = end.and_then(|bytes| start.checked_add(bytes));
        let end = end.filter(|end| (start..=length).contains(end) && *end != start);
        let end = end.ok_or(StreamError::Damaged("the state is too long"))?;
        // Memory is allocated only for data that arrives, not for a length that the stream claims.
        while state.len() < end {
            let start = state.len();
            state.resize(end.min(start.saturating_add(PIECE_BYTES)), 0);
            records.read_data(&mut state[start..])?;
        }
    }
    Ok(state)
}

/// Returns the files that follow `state`, in their order.
fn expected_files(description: &Description) -> Vec<ExpectedFile> {
    let changed_pages = description.parent.map(|_| ExpectedFile {
        name: CHANGED_PAGES_FILE.to_owned(),
        bytes: Some(PageSet::file_size(description.page_count())),
    });
    let memory = ExpectedFile {
        name: MEMORY_FILE.to_owned(),
        bytes: Some(description.memory_bytes),
    };
    let disks = description.disks.iter().map(|disk| ExpectedFile {
        name: SavedDisk::file_name(&disk.id),
        bytes: (disk.contents == DiskContents::Unchanged).then_some(0),
    });
    let files = changed_pages.into_iter().chain([memory]);
    files.chain(disks).collect()
}
