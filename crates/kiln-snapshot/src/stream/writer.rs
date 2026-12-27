//! Writes a snapshot stream.

use std::io::{self, Write};
use std::ops::Range;

use super::STREAM_FORMAT;
use super::record::{Preamble, Record};
use crate::{RecordWriter, Run, RunningChecksum, runs};

/// A stream that is being written.
#[derive(Debug)]
pub struct StreamWriter<W: Write> {
    /// The records so far.
    records: RecordWriter<W, RunningChecksum>,
}

impl<W: Write> StreamWriter<W> {
    /// Starts a stream.
    ///
    /// # Errors
    ///
    /// Fails if `output` does not accept the data.
    pub fn new(output: W) -> io::Result<Self> {
        let mut writer = Self {
            records: RecordWriter::new(output),
        };
        writer.records.write_record(&Preamble {
            format: STREAM_FORMAT,
        })?;
        Ok(writer)
    }

    /// Starts a file with this length. `state` must be the first one, and the others must follow in
    /// the order `changed-pages`, `memory`, and the disks as `state` lists them.
    ///
    /// # Errors
    ///
    /// Fails if the output does not accept the data.
    pub fn begin_file(&mut self, name: &str, bytes: u64) -> io::Result<()> {
        let name = name.to_owned();
        self.records.write_record(&Record::File { name, bytes })
    }

    /// Writes content of the current file. Positions must increase. Blocks of zeros are omitted.
    ///
    /// # Errors
    ///
    /// Fails if the output does not accept the data.
    pub fn write_data(&mut self, position: u64, data: &[u8]) -> io::Result<()> {
        for run in runs(data) {
            if let Run::Content(part) = run {
                self.write_block(position, data, part)?;
            }
        }
        Ok(())
    }

    /// Writes a whole file of which nothing is omitted.
    ///
    /// # Errors
    ///
    /// Fails if the output does not accept the data.
    pub fn write_file(&mut self, name: &str, content: &[u8]) -> io::Result<()> {
        self.begin_file(name, u64::try_from(content.len()).unwrap_or(u64::MAX))?;
        if content.is_empty() {
            return Ok(());
        }
        self.write_block(0, content, 0..content.len())
    }

    /// Ends the stream, which is complete afterwards.
    ///
    /// # Errors
    ///
    /// Fails if the output does not accept the data.
    pub fn finish(mut self) -> io::Result<()> {
        let crc32 = self.records.checksum();
        self.records.write_record(&Record::End { crc32 })?;
        self.records.flush()
    }

    /// Writes a part of `data`, which is at `position` in the current file.
    fn write_block(&mut self, position: u64, data: &[u8], part: Range<usize>) -> io::Result<()> {
        let start = u64::try_from(part.start).unwrap_or(u64::MAX);
        let block = data.get(part).ok_or(io::ErrorKind::InvalidInput)?;
        self.records.write_record(&Record::Data {
            position: position.saturating_add(start),
            bytes: u64::try_from(block.len()).unwrap_or(u64::MAX),
        })?;
        self.records.write_data(block)
    }
}
