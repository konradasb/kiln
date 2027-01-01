//! Records with data, for snapshot streams and live migrations.
//!
//! A record is a line of JSON, and raw bytes can follow it. A snapshot stream may be stored
//! anywhere, so both sides compute the checksum of all bytes, and the last record proves that the
//! stream is undamaged. The connection of a live migration protects its content itself. Its records
//! have no checksum, and large content bypasses the buffers of this module.

use std::io::{self, BufRead, BufReader, BufWriter, ErrorKind, Read, Write};
use std::ops::Range;

use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

use crate::Checksum;
use crate::checksum::{Digest, RunningChecksum};

/// The maximum length of a line. The longest one has the name of a file, whose length is limited.
const MAX_LINE_BYTES: u64 = 4096;

/// The granularity at which zeros are omitted. A smaller one adds more records than it saves data.
const BLOCK_BYTES: usize = 4096;

/// The unit in which a block is compared with zeros, which the compiler turns into vector
/// instructions.
const LANE_BYTES: usize = 64;

/// Reasons why records cannot be read.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RecordError {
    /// The input cannot be read.
    #[error("cannot read the stream: {0}")]
    Read(#[from] io::Error),
    /// The stream is truncated, or was modified.
    #[error("the stream is incomplete or damaged: {0}")]
    Damaged(&'static str),
}

/// Reads records, and passes all input to a digest.
#[derive(Debug)]
pub struct RecordReader<R, D = ()> {
    /// The stream.
    input: BufReader<R>,
    /// The digest so far.
    digest: D,
}

/// Writes records, and passes all output to a digest.
#[derive(Debug)]
pub struct RecordWriter<W: Write, D = ()> {
    /// The destination. The buffer combines short records with the data after them.
    output: BufWriter<W>,
    /// The digest so far.
    digest: D,
}

/// A part of a block of data that consists of whole blocks with content, or of zeros.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Run {
    /// The positions of blocks of which each has a byte other than zero.
    Content(Range<usize>),
    /// The positions of blocks of zeros.
    Zeros(Range<usize>),
}

impl<R: Read> RecordReader<R, RunningChecksum> {
    /// Returns the checksum of all input so far.
    #[must_use]
    pub fn checksum(&self) -> Checksum {
        self.digest.finish()
    }
}

impl<R: Read> RecordReader<R> {
    /// Moves content that follows a record and is already in the buffer to the start of `data`.
    /// Returns its length. The rest of the content can then be read from [`Self::input`].
    pub fn take_buffered(&mut self, data: &mut [u8]) -> usize {
        let buffered = self.input.buffer();
        let length = buffered.len().min(data.len());
        if let (Some(target), Some(source)) = (data.get_mut(..length), buffered.get(..length)) {
            target.copy_from_slice(source);
        }
        self.input.consume(length);
        length
    }

    /// Returns the stream after everything that has been read. The buffer must be empty, or the
    /// stream has lost its start.
    pub fn input(&mut self) -> &mut R {
        self.input.get_mut()
    }
}

impl<R: Read, D: Digest> RecordReader<R, D> {
    /// Returns a reader for this input.
    pub fn new(input: R) -> Self {
        Self {
            input: BufReader::new(input),
            digest: D::default(),
        }
    }

    /// Reads the next record.
    ///
    /// # Errors
    ///
    /// Fails if the input ends, or if the next line is not such a record.
    pub fn read_record<Record: DeserializeOwned>(&mut self) -> Result<Record, RecordError> {
        let line = self.read_line()?;
        serde_json::from_slice(&line).map_err(|_| RecordError::Damaged("a record is invalid"))
    }

    /// Fills `data` with the content that follows a record.
    ///
    /// # Errors
    ///
    /// Fails if the input ends before that.
    pub fn read_data(&mut self, data: &mut [u8]) -> Result<(), RecordError> {
        self.input.read_exact(data).map_err(|error| {
            if error.kind() == ErrorKind::UnexpectedEof {
                RecordError::Damaged("the stream ends within a block of data")
            } else {
                error.into()
            }
        })?;
        self.digest.update(data);
        Ok(())
    }

    /// Reads a line, with its line ending.
    ///
    /// # Errors
    ///
    /// Fails if the input ends before the end of the line, or if the line is too long.
    pub fn read_line(&mut self) -> Result<Vec<u8>, RecordError> {
        let mut line = Vec::new();
        let mut limited = self.input.by_ref().take(MAX_LINE_BYTES);
        limited.read_until(b'\n', &mut line)?;
        if line.last() == Some(&b'\n') {
            self.digest.update(&line);
            return Ok(line);
        }
        let is_too_long = u64::try_from(line.len()).is_ok_and(|length| length == MAX_LINE_BYTES);
        Err(RecordError::Damaged(if is_too_long {
            "a line is too long"
        } else {
            "the stream ends before its last record"
        }))
    }
}

impl<W: Write> RecordWriter<W, RunningChecksum> {
    /// Returns the checksum of all output so far.
    #[must_use]
    pub fn checksum(&self) -> Checksum {
        self.digest.finish()
    }
}

impl<W: Write> RecordWriter<W> {
    /// Sends everything that is still in the buffer, and returns the output for the content that
    /// follows the last record.
    ///
    /// # Errors
    ///
    /// Fails if the output does not accept the data.
    pub fn output(&mut self) -> io::Result<&mut W> {
        self.output.flush()?;
        Ok(self.output.get_mut())
    }

    /// Sends the last record at once. An error proves that the other side never receives the whole
    /// record. After an error of [`Self::flush`], in contrast, a drop of the writer sends the rest.
    ///
    /// # Errors
    ///
    /// Fails if the output does not accept the data.
    pub fn send_last_record(&mut self, record: &impl Serialize) -> io::Result<()> {
        let line = line_of(record)?;
        self.output()?.write_all(&line)
    }
}

impl<W: Write, D: Digest> RecordWriter<W, D> {
    /// Returns a writer for this output.
    pub fn new(output: W) -> Self {
        Self {
            output: BufWriter::new(output),
            digest: D::default(),
        }
    }

    /// Writes a record.
    ///
    /// # Errors
    ///
    /// Fails if the output does not accept the data.
    pub fn write_record(&mut self, record: &impl Serialize) -> io::Result<()> {
        self.write_data(&line_of(record)?)
    }

    /// Writes the data that belongs to the last record.
    ///
    /// # Errors
    ///
    /// Fails if the output does not accept the data.
    pub fn write_data(&mut self, data: &[u8]) -> io::Result<()> {
        self.digest.update(data);
        self.output.write_all(data)
    }

    /// Sends everything that is still in the buffer.
    ///
    /// # Errors
    ///
    /// Fails if the output does not accept the data.
    pub fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

/// Returns the line of a record.
fn line_of(record: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(record)?;
    line.push(b'\n');
    Ok(line)
}

/// Divides data into runs of blocks with content and runs of zeros, in order. A block has 4 KiB,
/// the page size of a guest.
pub fn runs(data: &[u8]) -> impl Iterator<Item = Run> + '_ {
    let mut start = 0;
    std::iter::from_fn(move || {
        let mut blocks = data.get(start..)?.chunks(BLOCK_BYTES).map(is_zero);
        let zeros = blocks.next()?;
        let count = blocks.take_while(|next| *next == zeros).count();
        let size = count.saturating_add(1).saturating_mul(BLOCK_BYTES);
        let run = start..start.saturating_add(size).min(data.len());
        start = run.end;
        Some(if zeros {
            Run::Zeros(run)
        } else {
            Run::Content(run)
        })
    })
}

/// Returns whether a block contains only zeros.
fn is_zero(block: &[u8]) -> bool {
    let mut lanes = block.chunks(LANE_BYTES);
    lanes.all(|lane| lane.iter().fold(0, |bits, byte| bits | byte) == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_can_bypass_the_buffer() {
        // The data after the record is larger than the buffer.
        let data: Vec<u8> = (0..=250).cycle().take(100_000).collect();
        let stream = [b"[1,2]\n", &data[..]].concat();
        let mut reader = RecordReader::<_, ()>::new(&stream[..]);
        assert_eq!(reader.read_record::<[u8; 2]>().unwrap(), [1, 2]);
        let mut received = vec![0; data.len()];
        let buffered = reader.take_buffered(&mut received);
        assert!((1..data.len()).contains(&buffered));
        let rest = &mut received[buffered..];
        reader.input().read_exact(rest).unwrap();
        assert!(received == data);
        assert_eq!(reader.take_buffered(&mut received), 0);
    }

    #[test]
    fn the_problem_of_an_incomplete_stream_is_named() {
        let problem = |stream: &[u8]| {
            let mut reader = RecordReader::<_, ()>::new(stream);
            reader.read_line().unwrap_err().to_string()
        };
        assert!(problem(b"[1").ends_with("ends before its last record"));
        assert!(problem(&[b'x'; 5000]).ends_with("a line is too long"));
        let mut reader = RecordReader::<_, ()>::new(&b"data"[..]);
        let error = reader.read_data(&mut [0; 5]).unwrap_err().to_string();
        assert!(error.ends_with("ends within a block of data"), "{error}");
    }

    #[test]
    fn runs_cover_all_data() {
        assert_eq!(runs(&[]).count(), 0);
        let mut data = vec![0; 5 * BLOCK_BYTES + 7];
        data[BLOCK_BYTES] = 1;
        data[3 * BLOCK_BYTES - 1] = 1;
        data[5 * BLOCK_BYTES + 6] = 1;
        let expected = [
            Run::Zeros(0..BLOCK_BYTES),
            Run::Content(BLOCK_BYTES..3 * BLOCK_BYTES),
            Run::Zeros(3 * BLOCK_BYTES..5 * BLOCK_BYTES),
            Run::Content(5 * BLOCK_BYTES..data.len()),
        ];
        assert!(runs(&data).eq(expected));
    }
}
