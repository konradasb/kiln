//! The body of a response.
//!
//! Kiln sends a length with each document, and closes the connection after a stream. A gateway may
//! divide either of them into chunks, or send a short stream with its length.

use std::io::{self, ErrorKind, Read};

use crate::endpoint::Connection;

/// The maximum length of a line between two chunks, in bytes.
const MAX_LINE_LENGTH: usize = 4 << 10;

/// The maximum number of header lines after the last chunk.
const MAX_TRAILERS: usize = 64;

/// How to find the end of a body.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Framing {
    /// The body ends with the connection.
    Connection,
    /// The body has this number of further bytes.
    Length(u64),
    /// The body consists of chunks, and the line with the size of the next one follows.
    ChunkSize,
    /// The current chunk has this number of further bytes, which is not zero.
    Chunk(u64),
    /// The end of the line after the content of a chunk follows.
    ChunkEnd,
}

/// The body of a response, which is read from its connection.
#[derive(Debug)]
pub(crate) struct Body<R> {
    /// The connection.
    source: R,
    /// The rest of the body.
    framing: Framing,
}

impl<R: Read> Body<R> {
    /// Returns the body that follows on a connection.
    pub(crate) fn new(source: R, framing: Framing) -> Self {
        Self { source, framing }
    }

    /// Reads bytes of a part of the body with a known size. Returns their number, and the size of
    /// the rest.
    fn read_part(&mut self, buffer: &mut [u8], size: u64) -> io::Result<(usize, u64)> {
        let count = (&mut self.source).take(size).read(buffer)?;
        if count == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let read = u64::try_from(count).map_err(io::Error::other)?;
        Ok((count, size.saturating_sub(read)))
    }

    /// Reads the size of the next chunk. After the last chunk, reads the rest of the body.
    fn read_chunk_size(&mut self) -> io::Result<Framing> {
        let line = self.read_line()?;
        let digits = line.split(|byte| *byte == b';').next();
        let digits = digits.unwrap_or_default().trim_ascii();
        let is_number = digits.iter().all(u8::is_ascii_hexdigit);
        let digits = str::from_utf8(digits).ok().filter(|_| is_number);
        let size = digits.and_then(|digits| u64::from_str_radix(digits, 16).ok());
        let size = size.ok_or_else(|| invalid("a chunk has an invalid size"))?;
        if size > 0 {
            return Ok(Framing::Chunk(size));
        }
        for _ in 0..MAX_TRAILERS {
            if self.read_line()?.is_empty() {
                return Ok(Framing::Length(0));
            }
        }
        Err(invalid("too many headers follow the last chunk"))
    }

    /// Reads a line, and returns it without its end.
    fn read_line(&mut self) -> io::Result<Vec<u8>> {
        let mut line = Vec::new();
        let mut byte = [0];
        while line.len() < MAX_LINE_LENGTH {
            self.source.read_exact(&mut byte)?;
            if byte == *b"\n" {
                line.pop_if(|last| *last == b'\r');
                return Ok(line);
            }
            line.extend_from_slice(&byte);
        }
        Err(invalid("a line between two chunks is too long"))
    }
}

impl Body<Connection> {
    /// Removes the deadline, for a body that lasts for as long as the VM.
    pub(crate) fn remove_deadline(&mut self) {
        self.source.remove_deadline();
    }

    /// Returns the connection after an upgrade to another protocol.
    pub(crate) fn into_connection(self) -> Connection {
        self.source
    }
}

impl<R: Read> Read for Body<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            match self.framing {
                Framing::Connection => return self.source.read(buffer),
                Framing::Length(0) => return Ok(0),
                Framing::Length(size) => {
                    let (count, rest) = self.read_part(buffer, size)?;
                    self.framing = Framing::Length(rest);
                    return Ok(count);
                }
                Framing::ChunkSize => self.framing = self.read_chunk_size()?,
                Framing::Chunk(size) => {
                    let (count, rest) = self.read_part(buffer, size)?;
                    self.framing = match rest {
                        0 => Framing::ChunkEnd,
                        rest => Framing::Chunk(rest),
                    };
                    return Ok(count);
                }
                Framing::ChunkEnd => {
                    if !self.read_line()?.is_empty() {
                        return Err(invalid("a chunk is longer than its size"));
                    }
                    self.framing = Framing::ChunkSize;
                }
            }
        }
    }
}

/// Returns the error for an invalid body.
fn invalid(reason: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}
