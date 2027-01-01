//! Download of layers, several at the same time.
//!
//! Layers have up to several gigabytes, so a connection can fail in the middle. The next attempt
//! then requests only the rest. A layer is complete when it has the size and the digest in the
//! manifest.
//!
//! A file can also contain the start of its layer from an earlier download. This part is untrusted:
//! it is read again for the digest. If the digest of the complete layer is wrong, the part may be
//! the cause, and the whole layer is downloaded once more.

use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::{mem, panic, thread};

use kiln_oci_image::{Digest, ImageReference, IncrementalDigest};
use kiln_units::ByteSize;

use crate::error::{Failure, RegistryError};
use crate::http_client::{HttpClient, failure};
use crate::registry::{ImageDocuments, Registry, Session, check_digest};
use crate::retry::{Attempts, Phase};
use crate::url::Origin;

/// The maximum number of simultaneous downloads. Docker has the same limit.
const MAX_DOWNLOADS: usize = 3;

/// The size of the pieces of a download, in bytes.
const PIECE_SIZE: usize = 64 << 10;

/// A layer, and the file to which it is written.
#[derive(Clone, Copy, Debug)]
pub struct LayerFile<'file> {
    /// The digest in the manifest.
    pub digest: Digest,
    /// The size in the manifest.
    pub size: ByteSize,
    /// A file for reading and writing. It is empty, or contains the start of the layer from an
    /// earlier download. During the download, its size is the number of downloaded bytes.
    pub file: &'file File,
}

impl Registry {
    /// Downloads the missing parts of layers, and compares the digests of the complete layers.
    ///
    /// # Errors
    ///
    /// Fails if a layer cannot be downloaded or written. The files are then incomplete, and another
    /// call can continue the download.
    pub fn download_layers(
        &self,
        reference: &ImageReference,
        documents: &ImageDocuments,
        layers: &[LayerFile<'_>],
    ) -> Result<(), RegistryError> {
        let session = Session::after(self, reference, documents);
        let next = AtomicUsize::new(0);
        let has_failed = AtomicBool::new(false);
        let first_failure = Mutex::new(None);
        let work = || {
            let mut client = HttpClient::new(&self.setup);
            while !has_failed.load(Ordering::Relaxed)
                && let Some(layer) = layers.get(next.fetch_add(1, Ordering::Relaxed))
            {
                let download = Download::new(&session, layer, &has_failed);
                if let Err(failure) = download.run(&mut client) {
                    // The other downloads fail too, but only as a consequence.
                    let first = first_failure.lock();
                    let mut first = first.unwrap_or_else(PoisonError::into_inner);
                    first.get_or_insert(failure);
                    has_failed.store(true, Ordering::Relaxed);
                }
            }
        };
        let others = layers.len().min(MAX_DOWNLOADS).saturating_sub(1);
        work_together(others, thread::Builder::new, work);
        let failure = first_failure.into_inner();
        match failure.unwrap_or_else(PoisonError::into_inner) {
            Some(failure) => Err(self.explain(failure)),
            None => Ok(()),
        }
    }
}

/// Runs `work` on this thread and on `others` more threads, and waits for all of them. `builder`
/// returns the properties of a new thread. If the host permits fewer threads, they do all the work.
fn work_together(
    others: usize,
    builder: impl Fn() -> thread::Builder,
    work: impl Fn() + Copy + Send,
) {
    thread::scope(|scope| {
        let mut threads = Vec::new();
        for _ in 0..others {
            match builder().spawn_scoped(scope, work) {
                Ok(thread) => threads.push(thread),
                Err(error) => {
                    log::debug!("cannot start another thread for downloads: {error}");
                    break;
                }
            }
        }
        work();
        for thread in threads {
            if let Err(panic) = thread.join() {
                panic::resume_unwind(panic);
            }
        }
    });
}

/// The download of one layer.
struct Download<'download> {
    /// The session.
    session: &'download Session<'download>,
    /// The layer.
    layer: &'download LayerFile<'download>,
    /// Whether another download has failed.
    is_cancelled: &'download AtomicBool,
    /// The number of downloaded bytes.
    position: u64,
    /// The digest of these bytes.
    digest: IncrementalDigest,
    /// Whether some of these bytes are from an earlier download.
    has_earlier_part: bool,
}

impl<'download> Download<'download> {
    /// Returns a download that has not started.
    fn new(
        session: &'download Session<'download>,
        layer: &'download LayerFile<'download>,
        is_cancelled: &'download AtomicBool,
    ) -> Self {
        Self {
            session,
            layer,
            is_cancelled,
            position: 0,
            digest: IncrementalDigest::default(),
            has_earlier_part: false,
        }
    }

    /// Downloads the missing part of the layer, and compares the digest of the whole layer.
    fn run(mut self, client: &mut HttpClient<'_>) -> Result<(), Failure> {
        self.read_earlier_part()?;
        self.fetch(client)?;
        let mut digest = mem::take(&mut self.digest).finish();
        if self.has_earlier_part && digest != self.layer.digest {
            log::debug!("downloading the layer {} from its start", self.layer.digest);
            self.restart()?;
            self.fetch(client)?;
            digest = mem::take(&mut self.digest).finish();
        }
        let part = format!("the layer {}", self.layer.digest);
        Ok(check_digest(&part, &self.layer.digest, &digest)?)
    }

    /// Reads the part of the layer that the file already contains. Discards the content of a file
    /// that is unreadable or larger than the layer.
    fn read_earlier_part(&mut self) -> Result<(), Failure> {
        let mut file = self.layer.file;
        if file.rewind().is_err() {
            return self.restart();
        }
        let mut piece = vec![0; PIECE_SIZE];
        loop {
            let Ok(count) = file.read(&mut piece) else {
                return self.restart();
            };
            if count == 0 {
                return Ok(());
            }
            let Some(end) = self.end_after(count) else {
                return self.restart();
            };
            self.digest.update(piece.get(..count).unwrap_or_default());
            self.position = end;
            self.has_earlier_part = true;
        }
    }

    /// Downloads the missing part of the layer with as many attempts as necessary.
    fn fetch(&mut self, client: &mut HttpClient<'_>) -> Result<(), Failure> {
        let mut attempts = Attempts::new(Phase::Transfer);
        // An attempt can discard the earlier part. The same bytes again are no progress.
        let mut furthest = self.position;
        // The last byte completes a layer, even if the connection then fails. A layer without a
        // size in the manifest needs a request too, which then fails.
        while self.position == 0 || self.position != self.layer.size.as_u64() {
            let Err(failure) = self.attempt(client) else {
                break;
            };
            if self.is_cancelled.load(Ordering::Relaxed) {
                return Err(failure);
            }
            if self.position > furthest {
                furthest = self.position;
                attempts.record_progress();
            }
            attempts.wait(failure)?;
        }
        Ok(())
    }

    /// Returns the position after `count` further bytes, unless the layer is smaller.
    fn end_after(&self, count: usize) -> Option<u64> {
        let end = self.position.checked_add(u64::try_from(count).ok()?)?;
        (end <= self.layer.size.as_u64()).then_some(end)
    }

    /// Requests the missing part of the layer, and writes it to the file.
    fn attempt(&mut self, client: &mut HttpClient<'_>) -> Result<(), Failure> {
        let path = format!("blobs/{}", self.layer.digest);
        let range = (self.position > 0).then(|| ("Range", format!("bytes={}-", self.position)));
        let mut fetched = self.session.get(client, &path, range.as_slice())?;
        let origin = fetched.url.origin.clone();
        let start = match fetched.response.status {
            206 => fetched
                .response
                .header("content-range")
                .and_then(range_start),
            200 => Some(0),
            _ => None,
        };
        if start != Some(self.position) {
            self.restart()?;
            // The server has either sent the whole layer, or not understood the request.
            if start != Some(0) {
                return Err(interruption(&origin, "the server did not send the rest"));
            }
        }
        let expected = self.layer.size.as_u64().saturating_sub(self.position);
        let length = fetched.response.length();
        if length.is_some_and(|length| length != expected) {
            return Err(wrong_size(&origin));
        }
        self.receive(&mut fetched.response, &origin)?;
        client.keep(&origin, fetched.response);
        Ok(())
    }

    /// Writes the content of a response to the file.
    fn receive(&mut self, response: &mut impl Read, origin: &Origin) -> Result<(), Failure> {
        let size = self.layer.size.as_u64();
        let mut piece = vec![0; PIECE_SIZE];
        while !self.is_cancelled.load(Ordering::Relaxed) {
            let count = response.read(&mut piece);
            let count = count.map_err(|error| failure(origin, &error))?;
            let piece = piece.get(..count).unwrap_or_default();
            if piece.is_empty() {
                if self.position == size {
                    return Ok(());
                }
                return Err(interruption(origin, "the server has closed the connection"));
            }
            let end = self.end_after(count).ok_or_else(|| wrong_size(origin))?;
            self.write(piece)?;
            self.position = end;
        }
        Err(interruption(origin, "another download has failed"))
    }

    /// Appends bytes to the file.
    fn write(&mut self, piece: &[u8]) -> Result<(), Failure> {
        self.digest.update(piece);
        let written = self.layer.file.write_all_at(piece, self.position);
        Ok(written.map_err(|error| RegistryError::Storage(error.to_string()))?)
    }

    /// Discards everything that was downloaded.
    fn restart(&mut self) -> Result<(), Failure> {
        self.position = 0;
        self.digest = IncrementalDigest::default();
        self.has_earlier_part = false;
        let emptied = self.layer.file.set_len(0);
        Ok(emptied.map_err(|error| RegistryError::Storage(error.to_string()))?)
    }
}

/// Returns the failure for a layer with more or fewer bytes than the manifest specifies.
fn wrong_size(origin: &Origin) -> Failure {
    let reason = "the size of a layer differs from the manifest";
    Failure::response(&origin.to_string(), reason)
}

/// Returns the failure for an incomplete transfer.
fn interruption(origin: &Origin, reason: &str) -> Failure {
    Failure::interruption(&origin.to_string(), &io::Error::other(reason))
}

/// Returns the first position in the header `Content-Range`, such as `bytes 100-199/200`.
fn range_start(header: &str) -> Option<u64> {
    let range = header.trim().strip_prefix("bytes")?.trim_start();
    let (start, _) = range.split_once('-')?;
    start.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lack_of_threads_does_not_prevent_the_work() {
        // The address space of a process is too small for the larger stack.
        for (stack_size, expected) in [(1 << 20, 3), (1 << 48, 1)] {
            let count = AtomicUsize::new(0);
            let builder = || thread::Builder::new().stack_size(stack_size);
            work_together(2, builder, || {
                count.fetch_add(1, Ordering::Relaxed);
            });
            assert_eq!(count.into_inner(), expected);
        }
    }

    #[test]
    fn a_range_has_a_start() {
        assert_eq!(range_start("bytes 100-199/200"), Some(100));
        assert_eq!(range_start("bytes 0-0/*"), Some(0));
        for invalid in ["", "bytes */200", "items 1-2/3", "bytes -1-2/3", "bytes 1"] {
            assert_eq!(range_start(invalid), None, "{invalid}");
        }
    }
}
