//! A snapshot that arrives as the response to its request.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::path::Path;

use kiln_api::Snapshot;
use kiln_snapshot::{SnapshotSink, SnapshotStream, StreamError, receive_snapshot};

use crate::Error;
use crate::endpoint::Connection;
use crate::timed_stream::{Limits, TimedStream};

/// The response to a snapshot request.
#[derive(Debug)]
pub(super) struct StreamedResponse {
    /// The connection, positioned at the start of the stream.
    connection: Connection,
}

impl StreamedResponse {
    /// Returns the response whose body follows on a connection.
    pub(super) fn new(connection: Connection) -> Self {
        Self { connection }
    }

    /// Stores the snapshot in a new directory.
    pub(super) fn store(self, directory: &Path) -> Result<Snapshot, Error> {
        let description = receive_snapshot(self.connection, directory)?;
        Ok(Snapshot::from(&description))
    }

    /// Writes the stream to an open file, and verifies that it is complete.
    pub(super) fn copy_to(self, output: impl AsFd) -> Result<Snapshot, Error> {
        let output = output.as_fd().try_clone_to_owned();
        let output = File::from(output.map_err(Error::SnapshotOutput)?);
        let mut input = CopyingReader {
            input: self.connection,
            // The output may be in non-blocking mode, and then needs a stream that waits.
            output: TimedStream::new(output, Limits::default()),
            output_error: None,
        };
        match verify(&mut input) {
            Ok(snapshot) => Ok(snapshot),
            Err(error) => Err(match input.output_error {
                Some(error) => Error::SnapshotOutput(error),
                None => error.into(),
            }),
        }
    }
}

/// Reads a whole stream, and returns the snapshot in it.
fn verify(input: impl Read) -> Result<Snapshot, StreamError> {
    let stream = SnapshotStream::open(input)?;
    let snapshot = Snapshot::from(stream.description());
    stream.read_files(&mut Discard)?;
    Ok(snapshot)
}

/// Writes everything that is read from the input to the output as well.
struct CopyingReader<R, W> {
    /// The input.
    input: R,
    /// The output.
    output: W,
    /// The error of the output, if it failed.
    output_error: Option<io::Error>,
}

impl<R: Read, W: Write> Read for CopyingReader<R, W> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.input.read(buffer)?;
        let bytes = buffer.get(..count).unwrap_or_default();
        if let Err(error) = self.output.write_all(bytes) {
            let kind = error.kind();
            self.output_error = Some(error);
            return Err(kind.into());
        }
        Ok(count)
    }
}

/// Discards the content of a stream.
struct Discard;

impl SnapshotSink for Discard {
    type Error = StreamError;

    fn begin_file(&mut self, _name: &str, _bytes: u64) -> Result<(), StreamError> {
        Ok(())
    }

    fn write_data(&mut self, _position: u64, _data: &[u8]) -> Result<(), StreamError> {
        Ok(())
    }
}
