//! Reader of HTTP/1.1 responses.

use std::io::{self, BufRead, BufReader, ErrorKind, Read};

/// The maximum size of the head of a response, in bytes.
const MAX_HEAD_SIZE: usize = 64 << 10;

/// The maximum number of headers.
const MAX_HEADERS: usize = 100;

/// The maximum number of interim responses before the response itself.
const MAX_INTERIM_RESPONSES: usize = 8;

/// The maximum length of the line with the size of a chunk, or of a line after the last chunk.
const MAX_CHUNK_LINE: usize = 4 << 10;

/// The end of the body.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Framing {
    /// The body has this number of further bytes.
    Length(u64),
    /// The body consists of chunks, and the current one has this number of further bytes. A line
    /// with the size of the next chunk follows.
    Chunks(u64),
    /// The body ends with the connection.
    Connection,
    /// The body has ended.
    Ended,
}

/// A response, whose body is read from the connection.
#[derive(Debug)]
pub(crate) struct Response<S> {
    /// The status code.
    pub(crate) status: u16,
    /// The headers, with names in lower case.
    headers: Vec<(String, String)>,
    /// The connection.
    source: BufReader<S>,
    /// The rest of the body.
    framing: Framing,
    /// Whether the server accepts another request on the connection.
    is_persistent: bool,
}

impl<S: Read> Response<S> {
    /// Reads the head of a response to a request that is not `HEAD`.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or with [`ErrorKind::InvalidData`] if the response is
    /// invalid.
    pub(crate) fn read(mut source: BufReader<S>) -> io::Result<Self> {
        for _ in 0..MAX_INTERIM_RESPONSES {
            let head = Head::read(&mut source)?;
            // The status 101 changes the protocol, which no request asks for.
            if matches!(head.status, 100 | 102..=199) {
                continue;
            }
            let framing = head.framing()?;
            let is_persistent = head.is_persistent && framing != Framing::Connection;
            return Ok(Self {
                status: head.status,
                headers: head.headers,
                source,
                framing,
                is_persistent,
            });
        }
        Err(invalid("too many interim responses"))
    }

    /// Returns the first header with a name in lower case.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers(name).next()
    }

    /// Returns all headers with a name in lower case.
    pub(crate) fn headers(&self, name: &str) -> impl Iterator<Item = &str> {
        let headers = self.headers.iter();
        headers
            .filter(move |(other, _)| other == name)
            .map(|(_, value)| value.as_str())
    }

    /// Returns the size of the body, if the server has specified it.
    pub(crate) fn length(&self) -> Option<u64> {
        match self.framing {
            Framing::Length(length) => Some(length),
            Framing::Ended => Some(0),
            _ => None,
        }
    }

    /// Returns the connection for another request, if the body was read to its end.
    pub(crate) fn into_connection(self) -> Option<BufReader<S>> {
        let is_complete = matches!(self.framing, Framing::Ended | Framing::Length(0));
        (is_complete && self.is_persistent).then_some(self.source)
    }

    /// Reads the size of the next chunk. After the last one, reads the rest of the body.
    fn next_chunk(&mut self) -> io::Result<()> {
        let line = read_line(&mut self.source)?;
        let digits = line.split(|byte| *byte == b';').next();
        let digits = digits.unwrap_or_default().trim_ascii();
        let is_number = !digits.is_empty() && digits.iter().all(u8::is_ascii_hexdigit);
        let digits = str::from_utf8(digits).ok().filter(|_| is_number);
        let size = digits.and_then(|digits| u64::from_str_radix(digits, 16).ok());
        let size = size.ok_or_else(|| invalid("invalid size of a chunk"))?;
        if size > 0 {
            self.framing = Framing::Chunks(size);
            return Ok(());
        }
        for _ in 0..MAX_HEADERS {
            if read_line(&mut self.source)?.is_empty() {
                self.framing = Framing::Ended;
                return Ok(());
            }
        }
        Err(invalid("too many headers after the last chunk"))
    }

    /// Reads bytes of a part of the body with a known size. Returns their number.
    fn read_part(&mut self, bytes: &mut [u8], size: u64) -> io::Result<u64> {
        let count = (&mut self.source).take(size).read(bytes)?;
        if count == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        u64::try_from(count).map_err(io::Error::other)
    }
}

impl<S: Read> Read for Response<S> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.framing == Framing::Chunks(0) {
            self.next_chunk()?;
        }
        let count = match self.framing {
            Framing::Ended | Framing::Length(0) => 0,
            Framing::Connection => {
                return match self.source.read(bytes) {
                    // Some servers end a TLS connection without a message. The content of an image
                    // has a size and a digest, and a shortened JSON document is invalid.
                    Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(0),
                    result => result,
                };
            }
            Framing::Length(size) => {
                let count = self.read_part(bytes, size)?;
                self.framing = Framing::Length(size.saturating_sub(count));
                count
            }
            Framing::Chunks(size) => {
                let count = self.read_part(bytes, size)?;
                let rest = size.saturating_sub(count);
                self.framing = Framing::Chunks(rest);
                if rest == 0 && !read_line(&mut self.source)?.is_empty() {
                    return Err(invalid("a chunk is longer than its size"));
                }
                count
            }
        };
        usize::try_from(count).map_err(io::Error::other)
    }
}

/// The head of a response.
struct Head {
    /// The status code.
    status: u16,
    /// The headers.
    headers: Vec<(String, String)>,
    /// Whether the server keeps the connection open.
    is_persistent: bool,
}

impl Head {
    /// Reads a head, and no byte of the body.
    fn read(source: &mut impl BufRead) -> io::Result<Self> {
        let mut bytes = Vec::new();
        loop {
            let known = bytes.len();
            let next = source.fill_buf()?;
            if next.is_empty() {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            let free = MAX_HEAD_SIZE.saturating_sub(known);
            if free == 0 {
                return Err(invalid("the headers are too large"));
            }
            bytes.extend(next.iter().take(free));
            let added = bytes.len().saturating_sub(known);
            let Some((head, size)) = Self::parse(&bytes)? else {
                source.consume(added);
                continue;
            };
            source.consume(size.saturating_sub(known));
            return Ok(head);
        }
    }

    /// Reads a head from its bytes. Returns also its size, or nothing if it is incomplete.
    fn parse(bytes: &[u8]) -> io::Result<Option<(Self, usize)>> {
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut response = httparse::Response::new(&mut headers);
        let status = response.parse(bytes);
        let status = status.map_err(|error| invalid(&error.to_string()))?;
        let httparse::Status::Complete(size) = status else {
            return Ok(None);
        };
        let headers = response.headers.iter().map(|header| {
            let value = String::from_utf8_lossy(header.value).into_owned();
            (header.name.to_ascii_lowercase(), value)
        });
        let headers: Vec<_> = headers.collect();
        let closes = headers.iter().any(|(name, value)| {
            name == "connection" && value.to_ascii_lowercase().contains("close")
        });
        let head = Self {
            status: response.code.unwrap_or_default(),
            headers,
            is_persistent: response.version == Some(1) && !closes,
        };
        Ok(Some((head, size)))
    }

    /// Returns the values of a header.
    fn values(&self, name: &str) -> Vec<&str> {
        let headers = self.headers.iter();
        let values = headers.filter(|(other, _)| other == name);
        values.map(|(_, value)| value.as_str()).collect()
    }

    /// Determines the end of the body.
    fn framing(&self) -> io::Result<Framing> {
        if matches!(self.status, 204 | 304) {
            return Ok(Framing::Ended);
        }
        let lengths = self.values("content-length");
        match (self.values("transfer-encoding").as_slice(), &lengths[..]) {
            ([], []) => Ok(Framing::Connection),
            ([], [first, rest @ ..]) => {
                let is_number = first.bytes().all(|byte| byte.is_ascii_digit());
                let length = first.parse().ok().filter(|_| is_number);
                let is_unique = rest.iter().all(|other| other == first);
                let length = length.filter(|_| is_unique).map(Framing::Length);
                length.ok_or_else(|| invalid("invalid length of the body"))
            }
            // Two framings are a sign of an attack on a proxy.
            ([encoding], []) if encoding.eq_ignore_ascii_case("chunked") => Ok(Framing::Chunks(0)),
            _ => Err(invalid("unsupported transfer encoding")),
        }
    }
}

/// Reads a line, and returns it without its end.
fn read_line(source: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let limit = u64::try_from(MAX_CHUNK_LINE).map_err(io::Error::other)?;
    let mut line = Vec::new();
    source.take(limit).read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(if line.len().saturating_add(1) < MAX_CHUNK_LINE {
            ErrorKind::UnexpectedEof.into()
        } else {
            invalid("a line between chunks is too long")
        });
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(line)
}

/// Returns the error for an invalid response.
fn invalid(reason: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}

#[cfg(test)]
mod tests;
