//! A reader that works ahead in a thread of its own.
//!
//! The steps of a conversion depend on each other only through a stream of bytes: the digest of the
//! compressed layer, the decompression, and the files. With a thread for each step, the conversion
//! takes as long as its slowest step, and not as long as all of them together.

use std::io::{self, BufRead, Read};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::thread::{Builder, Scope, ScopedJoinHandle};
use std::{mem, panic};

/// The size of a chunk, in bytes. A switch between threads costs little compared with a chunk.
const CHUNK_SIZE: usize = 256 << 10;

/// The number of chunks that wait for the consumer.
const CHUNKS_AHEAD: usize = 4;

/// A reader whose content is produced by another thread.
pub(crate) struct ReadAhead<'scope, R> {
    /// The chunks of the content, in order. An error is the last message.
    filled: Receiver<io::Result<Vec<u8>>>,
    /// Consumed chunks, whose memory the thread uses again.
    consumed: Sender<Vec<u8>>,
    /// The chunk that is being consumed.
    chunk: Vec<u8>,
    /// The number of consumed bytes in `chunk`.
    position: usize,
    /// The thread, which returns the source at the end.
    thread: ScopedJoinHandle<'scope, R>,
}

impl<'scope, R: Read + Send + 'scope> ReadAhead<'scope, R> {
    /// Starts a thread that reads from `source`.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(crate) fn start<'env>(
        scope: &'scope Scope<'scope, 'env>,
        name: &str,
        source: R,
    ) -> io::Result<Self> {
        let (filled_sender, filled) = sync_channel(CHUNKS_AHEAD);
        let (consumed, consumed_receiver) = channel();
        let thread = Builder::new()
            .name(name.to_owned())
            .spawn_scoped(scope, move || {
                read_chunks(source, &filled_sender, &consumed_receiver)
            })?;
        Ok(Self {
            filled,
            consumed,
            chunk: Vec::new(),
            position: 0,
            thread,
        })
    }

    /// Discards the rest of the content and ends the thread. Returns the source, and its error if it
    /// has failed.
    pub(crate) fn finish(mut self) -> (R, io::Result<()>) {
        let result = loop {
            match self.fill_buf().map(<[u8]>::len) {
                Ok(0) => break Ok(()),
                Ok(count) => self.consume(count),
                Err(error) => break Err(error),
            }
        };
        (self.stop(), result)
    }

    /// Ends the thread before the end of the content, and returns the source.
    pub(crate) fn stop(self) -> R {
        let Self { filled, thread, .. } = self;
        // The thread ends when it cannot send a chunk.
        drop(filled);
        thread
            .join()
            .unwrap_or_else(|panic| panic::resume_unwind(panic))
    }
}

impl<R> BufRead for ReadAhead<'_, R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.position >= self.chunk.len() {
            // The channel is closed at the end of the content.
            let next = self.filled.recv().unwrap_or_else(|_| Ok(Vec::new()))?;
            self.position = 0;
            let consumed = mem::replace(&mut self.chunk, next);
            // The thread may have ended, and then needs no memory.
            let _ = self.consumed.send(consumed);
        }
        Ok(self.chunk.get(self.position..).unwrap_or_default())
    }

    fn consume(&mut self, count: usize) {
        self.position = self.position.saturating_add(count).min(self.chunk.len());
    }
}

impl<R> Read for ReadAhead<'_, R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.fill_buf()?.read(bytes)?;
        self.consume(count);
        Ok(count)
    }
}

/// Reads chunks until the end of the source, an error, or the end of the consumer. Returns the
/// source.
fn read_chunks<R: Read>(
    mut source: R,
    filled: &SyncSender<io::Result<Vec<u8>>>,
    consumed: &Receiver<Vec<u8>>,
) -> R {
    loop {
        let mut chunk = consumed.try_recv().unwrap_or_default();
        chunk.resize(CHUNK_SIZE, 0);
        let (length, error) = fill(&mut source, &mut chunk);
        chunk.truncate(length);
        let is_complete = length < CHUNK_SIZE;
        if length > 0 && filled.send(Ok(chunk)).is_err() {
            return source;
        }
        if let Some(error) = error {
            // Without a consumer, the error does not matter.
            let _ = filled.send(Err(error));
            return source;
        }
        if is_complete {
            return source;
        }
    }
}

/// Reads until the chunk is full or the source ends. Returns the number of bytes, and the error that
/// occurred after them.
fn fill(source: &mut impl Read, chunk: &mut [u8]) -> (usize, Option<io::Error>) {
    let mut length = 0;
    while let Some(rest) = chunk.get_mut(length..).filter(|rest| !rest.is_empty()) {
        match source.read(rest) {
            Ok(0) => break,
            Ok(count) => length = length.saturating_add(count),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return (length, Some(error)),
        }
    }
    (length, None)
}

#[cfg(test)]
mod tests {
    use std::io::repeat;
    use std::thread;

    use super::*;

    /// A source that fails after its content.
    struct Failing(&'static [u8]);

    impl Read for Failing {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            match self.0.read(bytes)? {
                0 => Err(io::Error::other("broken")),
                count => Ok(count),
            }
        }
    }

    #[test]
    fn the_content_arrives_in_order() {
        let content: Vec<u8> = (0..3_000_000_u32).map(|n| n.to_le_bytes()[1]).collect();
        thread::scope(|scope| {
            let mut reader = ReadAhead::start(scope, "test", &content[..]).unwrap();
            let mut read = Vec::new();
            reader.read_to_end(&mut read).unwrap();
            assert!(read == content);
            let (rest, result) = reader.finish();
            assert!(rest.is_empty() && result.is_ok());
        });
    }

    #[test]
    fn an_error_comes_after_the_content_before_it() {
        thread::scope(|scope| {
            let mut reader = ReadAhead::start(scope, "test", Failing(b"content")).unwrap();
            let mut read = Vec::new();
            let error = reader.read_to_end(&mut read).unwrap_err();
            assert_eq!(error.to_string(), "broken");
            assert_eq!(read, b"content");
        });
    }

    #[test]
    fn a_reader_of_endless_content_can_be_stopped() {
        thread::scope(|scope| {
            let mut reader = ReadAhead::start(scope, "test", repeat(1)).unwrap();
            assert_eq!(reader.fill_buf().unwrap().first(), Some(&1));
            reader.stop();
        });
    }
}
