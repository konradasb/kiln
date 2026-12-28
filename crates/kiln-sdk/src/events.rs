//! The event stream of a VM.

use std::io::{BufRead, BufReader, Read};

use kiln_api::Event;

use crate::Error;
use crate::client::read;
use crate::endpoint::Connection;
use crate::exchange::Body;

/// Maximum length of a line in bytes. The sender is untrusted.
const MAX_LINE_SIZE: u64 = 1 << 20;

/// The events of a VM, returned by [`Client::events`](crate::Client::events).
///
/// The iterator blocks until the next event. It ends when the VM is deleted or its process ends.
#[derive(Debug)]
pub struct Events {
    /// The connection with the event stream.
    stream: BufReader<Body<Connection>>,
}

impl Events {
    /// Returns the events that arrive over a connection.
    pub(crate) fn new(stream: Body<Connection>) -> Self {
        Self {
            stream: BufReader::new(stream),
        }
    }

    /// Reads the next event.
    fn read_next(&mut self) -> Result<Option<Event>, Error> {
        loop {
            let mut line = Vec::new();
            let mut limited = self.stream.by_ref().take(MAX_LINE_SIZE);
            let read_line = limited.read_until(b'\n', &mut line);
            read_line.map_err(Error::of_connection)?;
            let Some(line) = line.strip_suffix(b"\n") else {
                return if line.len() < usize::try_from(MAX_LINE_SIZE).unwrap_or(usize::MAX) {
                    // An incomplete line at the end of the stream is not an event.
                    Ok(None)
                } else {
                    Err(Error::InvalidResponse(
                        "an event exceeds the maximum size".to_owned(),
                    ))
                };
            };
            // The event number is also part of the document. Other fields of the stream are
            // ignored, so a newer Kiln can add some.
            if let Some(document) = line.strip_prefix(b"data:") {
                return read(document).map(Some);
            }
        }
    }
}

impl Iterator for Events {
    type Item = Result<Event, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        self.read_next().transpose()
    }
}
