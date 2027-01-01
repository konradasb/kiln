//! Disk images whose pieces are fetched into a cache file.
//!
//! Any number of VMs use an image concurrently, so a lock protects its state. The lock is held
//! neither during a fetch nor while a message is sent.

use std::fmt::{self, Debug, Formatter};
use std::fs::File;
use std::io;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use kiln_disk_protocol::{InvalidPieces, Pieces, ServerMessage};
use kiln_file_sync::check_write_back;
use thiserror::Error;

use super::cache_file::CacheFile;
use super::client::Client;
use crate::connection::failure_text;
use crate::error::{ServerError, catch};
use crate::fetch_queue::FetchQueue;
use crate::fetch_threads::FetchThreads;
use crate::read_only::{protect, reopen};
use crate::signal::Signal;
use crate::{Cancellation, DEFAULT_PARALLEL, SourceError, lock};

/// The maximum number of pieces that are requested while the lock is held, so that a VM with a
/// large request does not delay the others.
const PIECES_AT_ONCE: u64 = 4096;

/// The content of an image, which consists of numbered pieces, starting with 0.
pub trait DiskSource: Send + Sync {
    /// Returns the content of a piece. This is called from several threads concurrently, but not
    /// for the same piece. `cancellation` happens when no VM uses the image anymore.
    ///
    /// # Errors
    ///
    /// The reads of the guests that wait for the piece fail with an I/O error.
    fn fetch(&self, piece: u64, cancellation: &Cancellation) -> Result<Vec<u8>, SourceError>;

    /// Returns whether the cache file already contains a piece. This includes pieces of zeros, for
    /// which the file can have a hole. [`Image::new`] calls it once for each piece.
    ///
    /// A guest reads a wrong answer as zeros or as old data. [`Self::fetch`] returns before the
    /// piece is written, so its calls do not prove that the file contains the piece. After a crash
    /// of the host, the file can also lack pieces that were written. Compare the content with a
    /// checksum, for example.
    fn is_ready(&self, piece: u64) -> bool {
        let _ = piece;
        false
    }

    /// Reports that a guest waits for a piece. This is called at most once for each piece, not for
    /// those that were prefetched in time, and never concurrently. It must return immediately, and
    /// must not use the image.
    ///
    /// The best value of [`ImageSettings::ahead`] for this image on another host consists of the
    /// current value, followed by these pieces.
    fn waited(&self, piece: u64) {
        let _ = piece;
    }
}

/// The settings of an image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageSettings {
    /// The size of the disk, in bytes. It must be a multiple of 512.
    pub disk_size: u64,
    /// The size of each piece except the last, which can be shorter, in bytes. It must be a power
    /// of two from 4 KiB to 16 MiB. A guest waits for whole pieces.
    pub piece_size: u64,
    /// The pieces to prefetch, in descending order of priority, while a VM uses the image.
    pub ahead: Vec<u64>,
    /// The number of pieces to prefetch after each range that a guest waits for.
    pub read_ahead: u64,
    /// The maximum number of concurrent fetches. At most half of them prefetch, rounded up.
    pub parallel: NonZeroUsize,
}

impl ImageSettings {
    /// Returns settings for 16 concurrent fetches without prefetching. Both sizes are in bytes.
    #[must_use]
    pub fn new(disk_size: u64, piece_size: u64) -> Self {
        Self {
            disk_size,
            piece_size,
            ahead: Vec::new(),
            read_ahead: 0,
            parallel: DEFAULT_PARALLEL,
        }
    }
}

/// An image cannot be used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ImageError {
    /// The protocol does not allow the sizes.
    #[error(transparent)]
    Sizes(#[from] InvalidPieces),
    /// A piece to prefetch does not exist.
    #[error("piece {piece} cannot be prefetched, because the disk has {count} pieces")]
    Ahead {
        /// The number of the piece.
        piece: u64,
        /// The number of pieces.
        count: u64,
    },
    /// The cache file belongs to another disk.
    #[error("the cache file has a size of {actual} bytes, but the disk has {expected} bytes")]
    FileSize {
        /// The size of the file, in bytes.
        actual: u64,
        /// The size of the disk, in bytes.
        expected: u64,
    },
    /// The cache file cannot be used.
    #[error("cannot use the cache file: {0}")]
    File(#[from] io::Error),
}

/// A disk image whose pieces are fetched into a cache file when a guest first reads them. All
/// clones are the same image, which several VMs can use concurrently.
#[derive(Clone)]
pub struct Image(Arc<Shared>);

/// The state that all clones of an image share.
struct Shared {
    /// The cache file, for writing.
    cache: CacheFile,
    /// The division of the disk into pieces.
    pieces: Pieces,
    /// The number of pieces to prefetch after each range that a guest waits for.
    read_ahead: u64,
    /// The maximum number of concurrent fetches.
    parallel: usize,
    /// The content.
    source: Arc<dyn DiskSource>,
    /// The threads that fetch pieces. They end when no VM uses the image.
    threads: FetchThreads,
    /// The changing state.
    state: Mutex<State>,
}

/// The changing state of an image.
struct State {
    /// The VMs that use the image, with their numbers. A VM moves to the end when the fetch of a
    /// piece starts for it.
    clients: Vec<(u64, Client)>,
    /// The number of the last VM that arrived.
    last_client: u64,
    /// The pieces to prefetch.
    queue: FetchQueue,
    /// The state of each piece.
    progress: Vec<PieceProgress>,
    /// The number of running fetches.
    fetching: usize,
    /// The number of those that prefetch.
    ahead: usize,
    /// The cancellation of the fetches, which happens when the last client leaves.
    in_use: Option<Cancellation>,
}

/// The state of a piece.
#[derive(Clone, Copy, Debug, Default)]
struct PieceProgress {
    /// Whether the cache file contains the piece.
    is_ready: bool,
    /// Whether a guest has waited for the piece.
    was_waited_for: bool,
}

/// The use of an image by one VM, which ends on drop.
pub(super) struct Attachment {
    /// The image.
    image: Arc<Shared>,
    /// The number of the client.
    client: u64,
}

/// A fetch.
struct Fetch {
    /// The number of the piece.
    piece: u64,
    /// Whether no guest waited for the piece at the start.
    is_ahead: bool,
    /// The cancellation, which happens when no VM uses the image anymore.
    cancellation: Cancellation,
}

impl Image {
    /// Returns an image with this cache file, which must be open for reading and writing. An empty
    /// file is extended to the size of the disk, without the use of disk space.
    ///
    /// Nothing else may change the file while the image exists. This also applies to a second image
    /// for the same file.
    ///
    /// The VMs can only read the file. This function therefore removes the write permissions of the
    /// group and of other users, if there are any. Each VM receives its own descriptor, whose
    /// creation requires `/proc`.
    ///
    /// # Errors
    ///
    /// Fails if the settings are invalid, or if the file has another size or cannot be used.
    pub fn new(
        cache: File,
        settings: ImageSettings,
        source: Arc<dyn DiskSource>,
    ) -> Result<Self, ImageError> {
        let pieces = Pieces::new(settings.disk_size, settings.piece_size)?;
        let count = pieces.count();
        if let Some(piece) = settings.ahead.iter().copied().find(|piece| *piece >= count) {
            return Err(ImageError::Ahead { piece, count });
        }
        match cache.metadata()?.len() {
            0 => cache.set_len(settings.disk_size)?,
            size if size == settings.disk_size => {}
            actual => {
                return Err(ImageError::FileSize {
                    actual,
                    expected: settings.disk_size,
                });
            }
        }
        protect(&cache)?;
        // These calls fail here rather than for each VM.
        reopen(&cache)?;
        check_write_back(&cache)?;
        let progress = (0..count).map(|piece| PieceProgress {
            is_ready: source.is_ready(piece),
            was_waited_for: false,
        });
        let progress: Vec<_> = progress.collect();
        let mut queue = FetchQueue::new(progress.len());
        for (piece, progress) in (0..).zip(&progress) {
            if progress.is_ready {
                queue.skip(piece);
            }
        }
        for piece in settings.ahead {
            queue.expect(piece);
        }
        Ok(Self(Arc::new(Shared {
            cache: CacheFile::new(cache),
            pieces,
            read_ahead: settings.read_ahead,
            parallel: settings.parallel.get(),
            source,
            threads: FetchThreads::new(settings.parallel),
            state: Mutex::new(State {
                clients: Vec::new(),
                last_client: 0,
                queue,
                progress,
                fetching: 0,
                ahead: 0,
                in_use: None,
            }),
        })))
    }

    /// Returns the division of the disk into pieces.
    pub(super) fn pieces(&self) -> Pieces {
        self.0.pieces
    }

    /// Opens the cache file for a VM. Each VM needs its own descriptor, because the status flags of
    /// an open file apply to all its users.
    pub(super) fn open_for_vm(&self) -> io::Result<File> {
        self.0.cache.reopen()
    }

    /// Checks that the host has not lost data of the cache file.
    pub(super) fn check(&self) -> Result<(), ServerError> {
        self.0.cache.check()
    }

    /// Records that the host has lost data of the cache file.
    #[cfg(test)]
    pub(super) fn lose_data(&self) {
        self.0.cache.lose_data();
    }

    /// Adds a VM, and reports the ready pieces to it. `signal` is raised after each new report.
    pub(super) fn attach(&self, signal: Arc<Signal>) -> io::Result<Attachment> {
        let mut state = lock(&self.0.state);
        if state.in_use.is_none() {
            state.in_use = Some(Cancellation::new()?);
        }
        let mut client = Client::new(state.progress.len(), signal);
        for (piece, progress) in (0..).zip(&state.progress) {
            if progress.is_ready {
                client.report_ready(piece);
            }
        }
        let number = state.last_client.wrapping_add(1);
        state.last_client = number;
        state.clients.push((number, client));
        self.0.fetch(&mut state);
        Ok(Attachment {
            image: Arc::clone(&self.0),
            client: number,
        })
    }
}

impl Debug for Image {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let mut fields = formatter.debug_struct("Image");
        fields.field("cache", &self.0.cache);
        fields.field("pieces", &self.0.pieces);
        fields.finish_non_exhaustive()
    }
}

impl Attachment {
    /// Requests the missing pieces of a range that the guest waits for.
    pub(super) fn want(&self, pieces: &Range<u64>) {
        let mut start = pieces.start;
        while start < pieces.end {
            let end = start.saturating_add(PIECES_AT_ONCE).min(pieces.end);
            let mut state = lock(&self.image.state);
            state.want(self.client, start..end, &*self.image.source);
            if end == pieces.end {
                let count = self.image.pieces.count();
                let last = end.saturating_add(self.image.read_ahead).min(count);
                for piece in end..last {
                    state.queue.expect(piece);
                }
            }
            self.image.fetch(&mut state);
            start = end;
        }
    }

    /// Removes the next report for the VM, and returns its message.
    pub(super) fn next_report(&self) -> Option<ServerMessage> {
        let mut state = lock(&self.image.state);
        let client = state.client(self.client)?;
        client.next_report(&self.image.pieces)
    }
}

/// Removes the VM. Without VMs, all fetches are cancelled.
impl Drop for Attachment {
    fn drop(&mut self) {
        let mut state = lock(&self.image.state);
        state.clients.retain(|(number, _)| *number != self.client);
        if state.clients.is_empty() {
            if let Some(in_use) = state.in_use.take() {
                in_use.cancel();
            }
            self.image.threads.retire();
        }
    }
}

impl State {
    /// Returns the client with a number.
    fn client(&mut self, number: u64) -> Option<&mut Client> {
        let mut clients = self.clients.iter_mut();
        clients.find_map(|(other, client)| (*other == number).then_some(client))
    }

    /// Requests the missing pieces of a range for a client.
    fn want(&mut self, client: u64, pieces: Range<u64>, source: &dyn DiskSource) {
        let mut clients = self.clients.iter_mut();
        let Some((_, client)) = clients.find(|(number, _)| *number == client) else {
            return;
        };
        for piece in pieces {
            let index = usize::try_from(piece).ok();
            let Some(progress) = index.and_then(|index| self.progress.get_mut(index)) else {
                return;
            };
            // The client has a report of each ready piece, or will receive it.
            if progress.is_ready {
                continue;
            }
            client.want(piece);
            if !progress.was_waited_for {
                progress.was_waited_for = true;
                source.waited(piece);
            }
        }
    }

    /// Returns the next piece that a guest waits for. The VMs take turns, so that a VM with many
    /// requests does not delay the others.
    fn next_wanted(&mut self) -> Option<u64> {
        let mut clients = self.clients.iter_mut().enumerate();
        let (place, piece) = clients.find_map(|(place, (_, client))| {
            let piece = self.queue.next_wanted(|| client.next_wanted())?;
            Some((place, piece))
        })?;
        if let Some(clients) = self.clients.get_mut(place..) {
            clients.rotate_left(1);
        }
        Some(piece)
    }

    /// Returns the next piece to fetch, if the limit of concurrent fetches allows it. At most half
    /// of them prefetch, so that urgent requests do not have to wait.
    fn next_fetch(&mut self, parallel: usize) -> Option<Fetch> {
        let cancellation = self.in_use.clone()?;
        if self.fetching >= parallel {
            return None;
        }
        let (piece, is_ahead) = if let Some(piece) = self.next_wanted() {
            (piece, false)
        } else if self.ahead < parallel.div_ceil(2) {
            (self.queue.next_expected()?, true)
        } else {
            return None;
        };
        self.fetching = self.fetching.saturating_add(1);
        self.ahead = self.ahead.saturating_add(usize::from(is_ahead));
        Some(Fetch {
            piece,
            is_ahead,
            cancellation,
        })
    }

    /// Reports the result of a fetch to the clients.
    fn finish(&mut self, fetch: &Fetch, result: Result<(), SourceError>) {
        let Fetch {
            piece, is_ahead, ..
        } = *fetch;
        self.fetching = self.fetching.saturating_sub(1);
        self.ahead = self.ahead.saturating_sub(usize::from(is_ahead));
        let Err(error) = result else {
            let index = usize::try_from(piece).ok();
            if let Some(progress) = index.and_then(|index| self.progress.get_mut(index)) {
                progress.is_ready = true;
            }
            for (_, client) in &mut self.clients {
                client.report_ready(piece);
            }
            return;
        };
        self.queue.reset(piece);
        let is_cancelled = fetch.cancellation.is_cancelled();
        let message = failure_text(&format_args!("piece {piece}: {error}"));
        for (_, client) in &mut self.clients {
            // The reason can be the loss of the cache file, which ends all connections.
            client.interrupt();
            if !client.is_waiting_for(piece) {
                continue;
            }
            if is_cancelled {
                // This client arrived after the cancellation of the fetch.
                client.want(piece);
            } else {
                client.report_failure(piece, message.clone());
            }
        }
        if is_ahead && is_cancelled {
            // The next VM can still benefit from the piece.
            self.queue.expect(piece);
        }
    }
}

impl Shared {
    /// Starts as many fetches as the limit allows. The caller holds the lock of the state.
    fn fetch(self: &Arc<Self>, state: &mut State) {
        while let Some(fetch) = state.next_fetch(self.parallel) {
            let fetch = Arc::new(fetch);
            let (shared, running) = (Arc::clone(self), Arc::clone(&fetch));
            let started = self.threads.run(Box::new(move || {
                let result = catch(|| shared.store(&running));
                let mut state = lock(&shared.state);
                state.finish(&running, result);
                shared.fetch(&mut state);
            }));
            if let Err(error) = started {
                state.finish(&fetch, Err(error.into()));
            }
        }
    }

    /// Fetches a piece, and writes it to the cache file.
    fn store(&self, fetch: &Fetch) -> Result<(), SourceError> {
        let content = self.source.fetch(fetch.piece, &fetch.cancellation)?;
        let part = self
            .pieces
            .part(&(fetch.piece..fetch.piece.saturating_add(1)));
        if u64::try_from(content.len()) != Ok(part.size) {
            let actual = content.len();
            return Err(format!("the content has {actual} bytes instead of {}", part.size).into());
        }
        Ok(self.cache.write(&content, part.position)?)
    }
}
