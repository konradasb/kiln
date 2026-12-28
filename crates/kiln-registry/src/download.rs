//! Download of layers, several at the same time.
//!
//! Layers have up to several gigabytes, so a connection can fail in the middle. The next attempt
//! then requests only the rest. A layer is complete when it has the size and the digest in the
//! manifest.

use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::{panic, thread};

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
    /// An empty file. During the download, its size is the number of downloaded bytes.
    pub file: &'file File,
}

impl Registry {
    /// Downloads layers, and compares their digests.
    ///
    /// # Errors
    ///
    /// Fails if a layer cannot be downloaded or written. The files are then incomplete.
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
        thread::scope(|scope| {
            let threads: Vec<_> = (1..layers.len().min(MAX_DOWNLOADS))
                .map(|_| scope.spawn(work))
                .collect();
            work();
            for thread in threads {
                if let Err(panic) = thread.join() {
                    panic::resume_unwind(panic);
                }
            }
        });
        let failure = first_failure.into_inner();
        match failure.unwrap_or_else(PoisonError::into_inner) {
            Some(failure) => Err(self.explain(failure)),
            None => Ok(()),
        }
    }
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
        }
    }

    /// Downloads the layer with as many attempts as necessary.
    fn run(mut self, client: &mut HttpClient<'_>) -> Result<(), Failure> {
        let mut attempts = Attempts::new(Phase::Transfer);
        loop {
            let start = self.position;
            let Err(failure) = self.attempt(client) else {
                break;
            };
            if self.is_cancelled.load(Ordering::Relaxed) {
                return Err(failure);
            }
            if self.position > start {
                attempts.record_progress();
            }
            attempts.wait(failure)?;
        }
        let part = format!("the layer {}", self.layer.digest);
        let digest = self.digest.finish();
        Ok(check_digest(&part, &self.layer.digest, &digest)?)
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
            let end = u64::try_from(count).ok();
            let end = end.and_then(|count| self.position.checked_add(count));
            let end = end.filter(|end| *end <= size);
            let end = end.ok_or_else(|| wrong_size(origin))?;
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
    fn a_range_has_a_start() {
        assert_eq!(range_start("bytes 100-199/200"), Some(100));
        assert_eq!(range_start("bytes 0-0/*"), Some(0));
        for invalid in ["", "bytes */200", "items 1-2/3", "bytes -1-2/3", "bytes 1"] {
            assert_eq!(range_start(invalid), None, "{invalid}");
        }
    }
}
