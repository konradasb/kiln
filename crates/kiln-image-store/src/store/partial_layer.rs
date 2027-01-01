//! Files of layers that are being downloaded.
//!
//! The name of a file is the digest of its layer, so that a later command can continue an
//! interrupted download. The content is untrusted: the download verifies it again from the start,
//! and the conversion verifies the complete layer once more.
//!
//! A file is locked while a command uses it. Another command that needs the same layer, for example
//! for another image, then downloads the layer to a file of its own.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use kiln_error_codes::ErrorCode;
use kiln_oci_image::Digest;
use kiln_units::ByteSize;
use nix::libc;

use super::ImageStore;
use super::disk_lock::open_for_lock;
use super::locks::Lock;
use super::partial_file::PartialFile;
use super::removal::remove_file;
use crate::error::StoreError;

/// The start of the names.
const PREFIX: &str = "layer-sha256-";

/// The time after the last write for which an interrupted download can be continued.
pub(super) const MAX_AGE: Duration = Duration::from_hours(24);

/// The maximum size of all files of interrupted downloads together.
pub(super) const MAX_KEPT_SIZE: ByteSize = ByteSize::from_gib(8);

/// The file of a layer. No other command uses the file until it is closed.
#[derive(Debug)]
pub(crate) struct PartialLayer {
    /// The file, which contains the start of the layer.
    pub(crate) file: File,
    /// The path. A file without a path cannot be continued by a later command.
    path: Option<PathBuf>,
}

impl Drop for PartialLayer {
    fn drop(&mut self) {
        // A child process that starts now would keep a lock that only ends with the open file, and
        // the next command would not continue the download.
        let _ = self.file.unlock();
    }
}

impl PartialLayer {
    /// Opens the file of a layer, or creates an empty one. The caller has locked the store.
    fn open(directory: &Path, digest: &Digest) -> Result<Self, StoreError> {
        let path = directory.join(format!("{PREFIX}{}", digest.digits()));
        if let Some(file) = open_exclusively(&path) {
            let path = Some(path);
            return Ok(Self { file, path });
        }
        // The name is removed at once, and the storage as soon as the file is closed.
        let partial = PartialFile::create(directory)?;
        let file = partial.file.try_clone();
        Ok(Self {
            file: file.map_err(StoreError::about(&partial.path))?,
            path: None,
        })
    }

    /// Returns the number of bytes in the file.
    pub(crate) fn size(&self) -> ByteSize {
        let metadata = self.file.metadata();
        ByteSize::from_bytes(metadata.map_or(0, |metadata| metadata.len()))
    }
}

/// Opens and locks a file, which is created if it does not exist. Returns nothing if another
/// command uses the file, or if the path leads to something else than a file.
fn open_exclusively(path: &Path) -> Option<File> {
    let mut options = File::options();
    let options = options.read(true).write(true).create(true).truncate(false);
    let options = options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    let file = options.open(path).ok()?;
    let is_file = file.metadata().is_ok_and(|metadata| metadata.is_file());
    (is_file && file.try_lock().is_ok()).then_some(file)
}

impl ImageStore {
    /// Opens the files for the layers of an image. Each contains the part of its layer from an
    /// interrupted download, or nothing. The digests must be distinct.
    pub(crate) fn open_layers(
        &self,
        digests: impl Iterator<Item = Digest>,
    ) -> Result<BTreeMap<Digest, PartialLayer>, StoreError> {
        let _lock = Lock::of_store(&self.directory)?;
        let open = |digest| Ok((digest, PartialLayer::open(&self.directory, &digest)?));
        let layers: Result<_, _> = digests.map(open).collect();
        if layers.is_err() {
            // The first error is the important one. The next import removes the new files too.
            let _ = self.remove_unused_layers(MAX_KEPT_SIZE);
        }
        layers
    }

    /// Closes the files of layers. Removes them, unless a later command can continue the download.
    pub(crate) fn close_layers(
        &self,
        layers: impl Iterator<Item = PartialLayer>,
        can_continue: bool,
    ) -> Result<(), StoreError> {
        let _lock = Lock::of_store(&self.directory)?;
        for layer in layers {
            if let Some(path) = layer.path.as_ref().filter(|_| !can_continue) {
                remove_file(path)?;
            }
        }
        self.remove_unused_layers(MAX_KEPT_SIZE)
    }

    /// Removes the layers of interrupted downloads after an error that a full disk can cause. The
    /// user does not see these files, which can occupy several gigabytes.
    pub(crate) fn make_room_after(&self, error: &StoreError) {
        if error.code() == ErrorCode::ImageStoreNotUsable
            && let Err(error) = self.remove_interrupted_downloads()
        {
            log::debug!("cannot remove interrupted downloads: {error}");
        }
    }

    /// Removes the layers of all interrupted downloads that no command uses.
    pub(crate) fn remove_interrupted_downloads(&self) -> Result<(), StoreError> {
        let _lock = Lock::of_store(&self.directory)?;
        self.remove_unused_layers(ByteSize::ZERO)
    }

    /// Removes layers of interrupted downloads that are empty or too old, and the oldest ones until
    /// the others have at most `max_size` together. The caller has locked the store.
    pub(super) fn remove_unused_layers(&self, max_size: ByteSize) -> Result<(), StoreError> {
        let mut layers = Vec::new();
        for name in self.entries()? {
            let path = self.directory.join(&name);
            // Another file with this name is not from Kiln.
            if name.starts_with(PREFIX)
                && let Ok(metadata) = fs::symlink_metadata(&path)
                && metadata.is_file()
                && !is_in_use(&path)
            {
                let written = metadata.modified().map_err(StoreError::about(&path))?;
                layers.push((written, metadata.len(), path));
            }
        }
        layers.sort_unstable_by(|one, other| other.cmp(one));
        let now = SystemTime::now();
        let mut kept = 0_u64;
        for (written, size, path) in layers {
            let size_with_it = kept.saturating_add(size);
            if size > 0 && is_recent(written, now) && size_with_it <= max_size.as_u64() {
                kept = size_with_it;
            } else {
                remove_file(&path)?;
            }
        }
        Ok(())
    }
}

/// Returns whether a command uses the file of a layer. An unreadable file counts as unused.
fn is_in_use(path: &Path) -> bool {
    let check = |file: File| file.try_lock().map_err(io::Error::from).and(file.unlock());
    let lock = open_for_lock(path).and_then(check);
    lock.is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
}

/// Returns whether a download is recent enough to be continued. A time in the future comes from a
/// clock that was changed, and must not keep a file forever.
fn is_recent(written: SystemTime, now: SystemTime) -> bool {
    let age = now.duration_since(written);
    age.unwrap_or_else(|error| error.duration()) < MAX_AGE
}
