//! The file of an overlay that a migration copies to this host.
//!
//! The content passes through the page cache of the host, also for a disk with direct I/O. The file
//! is synced regularly, so that the last sync is short, and removed unless the VM continues here.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::ops::Range;
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use kiln_image::{ImageAccess, ImageError, lock};
use kiln_overlay::{Layers, OverlayOutline, ReceivedOverlay};
use kiln_units::ByteSize;
use rustix::io::Errno;

use crate::directory_sync::sync_directory_of;
use crate::disk_source::size_of;
use crate::overlay_file::MODE;
use crate::ring::Clearing;
use crate::{DiskError, system};

/// The amount of data after which the file is synced. The source gives up if this host does not
/// answer for 10 s, so a sync must not write much.
const SYNC_INTERVAL: u64 = 32 << 20;

/// The size of the buffer of zeros for a file system without holes.
const ZEROS: usize = 16 << 10;

/// A new overlay whose content comes from another host. A drop removes the file like
/// [`Self::remove`], unless [`Self::keep`] was called.
#[derive(Debug)]
pub struct ReceivedOverlayFile {
    /// The path.
    path: PathBuf,
    /// The file. It is locked until the overlay is complete.
    file: File,
    /// The sectors that have arrived.
    overlay: ReceivedOverlay,
    /// The number of bytes that were written since the last sync.
    unsynced: u64,
    /// Whether a VM could use the file after a crash of the host.
    is_usable: bool,
    /// Whether the VM continues on this host.
    is_kept: bool,
}

impl ReceivedOverlayFile {
    /// Creates the file, which must not exist. On return, its name is durable.
    pub(crate) fn create(
        path: &Path,
        outline: &OverlayOutline,
        layers: Layers,
    ) -> Result<Self, DiskError> {
        let mut options = OpenOptions::new();
        let options = options.read(true).write(true).create_new(true).mode(MODE);
        let file = options.open(path).map_err(|source| {
            if source.kind() == ErrorKind::AlreadyExists {
                DiskError::OverlayExists(path.to_owned())
            } else {
                DiskError::Create {
                    path: path.to_owned(),
                    source,
                }
            }
        })?;
        let created = lock(&file, ImageAccess::ReadWrite)
            .map_err(DiskError::from)
            .and_then(|()| Ok(ReceivedOverlay::create(&file, outline, layers)?))
            .and_then(|overlay| {
                sync_directory_of(path).map_err(ImageError::Open)?;
                Ok(overlay)
            });
        match created {
            Ok(overlay) => Ok(Self {
                path: path.to_owned(),
                file,
                overlay,
                unsynced: 0,
                is_usable: false,
                is_kept: false,
            }),
            Err(error) => {
                // If the file is in use, another VM has opened it before the lock.
                if !matches!(error, DiskError::Image(ImageError::InUse)) {
                    remove(path);
                }
                Err(error)
            }
        }
    }

    /// Returns the path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes the content of these sectors. The sectors come from the other host, and are checked.
    ///
    /// # Errors
    ///
    /// Fails if a sector is outside the disk, if `data` has another size, or if the file cannot be
    /// written.
    pub fn write(&mut self, sectors: Range<u64>, data: &[u8]) -> io::Result<()> {
        let position = self.position_of(&sectors)?;
        let size = u64::try_from(data.len()).unwrap_or(u64::MAX);
        if size != size_of(&sectors) {
            return Err(invalid("the data has another size than its sectors"));
        }
        self.file.write_all_at(data, position)?;
        self.overlay.insert(sectors);
        self.note_unsynced(size)
    }

    /// Fills these sectors with zeros. The sectors come from the other host, and are checked.
    ///
    /// # Errors
    ///
    /// Fails if a sector is outside the disk, or if the file cannot be written.
    pub fn clear(&mut self, sectors: Range<u64>) -> io::Result<()> {
        let position = self.position_of(&sectors)?;
        if self.overlay.contains_any(sectors.clone()) {
            clear_range(&self.file, position, size_of(&sectors))?;
            self.note_unsynced(size_of(&sectors))?;
        }
        self.overlay.insert(sectors);
        Ok(())
    }

    /// Makes everything durable that has arrived.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written or synced.
    pub fn commit(&mut self) -> io::Result<()> {
        self.unsynced = 0;
        self.overlay.commit(&self.file)
    }

    /// Completes the overlay, and unlocks it for the VM. On return, all content is durable.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written, synced or unlocked.
    pub fn complete(&mut self) -> io::Result<()> {
        self.is_usable = true;
        self.overlay.complete(&self.file)?;
        self.file.unlock()
    }

    /// Keeps the file, because the VM continues on this host.
    pub fn keep(mut self) {
        self.is_kept = true;
    }

    /// Removes the file, because the VM continues on the other host and the content is outdated
    /// from now on. If this is not possible, no VM can use the file, unless one does already.
    ///
    /// # Errors
    ///
    /// Fails if the file remains.
    pub fn remove(mut self) -> io::Result<()> {
        self.is_kept = true;
        self.discard()
    }

    /// Implements [`Self::remove`].
    fn discard(&self) -> io::Result<()> {
        // Without the lock, another VM uses the file. This does not wait, because a confined thread
        // may not sleep.
        lock(&self.file, ImageAccess::ReadWrite).map_err(io::Error::other)?;
        // A confined thread may not remove the file, and a crash of the host can restore it.
        if self.is_usable
            && let Err(error) = self.overlay.revoke(&self.file)
        {
            let path = self.path.display();
            log::warn!("a VM could use the outdated overlay {path}: {error}");
        }
        fs::remove_file(&self.path)
    }

    /// Returns the position of sectors in the file.
    fn position_of(&self, sectors: &Range<u64>) -> io::Result<u64> {
        if sectors.start >= sectors.end || sectors.end > self.overlay.sector_count() {
            return Err(invalid("a sector is outside the disk"));
        }
        Ok(self.overlay.data_position(sectors.start))
    }

    /// Syncs the file if enough data was written.
    fn note_unsynced(&mut self, bytes: u64) -> io::Result<()> {
        self.unsynced = self.unsynced.saturating_add(bytes);
        if self.unsynced < SYNC_INTERVAL {
            return Ok(());
        }
        self.unsynced = 0;
        // After an error, the caller gives up, so no later sync hides it.
        kiln_file_sync::sync_data(&self.file)
    }
}

impl Drop for ReceivedOverlayFile {
    fn drop(&mut self) {
        if !self.is_kept
            && let Err(error) = self.discard()
        {
            let path = self.path.display();
            log::warn!("cannot remove the overlay {path} of the failed migration: {error}");
        }
    }
}

/// Returns the error for an invalid request of the other host.
fn invalid(problem: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, problem)
}

/// Removes a file that this process has created.
fn remove(path: &Path) {
    if let Err(error) = fs::remove_file(path) {
        log::warn!("cannot remove {}: {error}", path.display());
    }
}

/// Fills a range of a file with zeros, with a hole if the file system supports it.
fn clear_range(file: &File, position: u64, bytes: u64) -> io::Result<()> {
    let size = ByteSize::from_bytes(bytes);
    match system::clear(file.as_fd(), position, size, Clearing::Deallocate) {
        Err(Errno::OPNOTSUPP) => write_zeros(file, position, bytes),
        result => Ok(result?),
    }
}

/// Fills a range of a file with zeros on a file system without holes.
fn write_zeros(file: &File, position: u64, bytes: u64) -> io::Result<()> {
    let zeros = [0; ZEROS];
    let (mut position, mut left) = (position, bytes);
    while left > 0 {
        let size = usize::try_from(left).unwrap_or(ZEROS).min(ZEROS);
        file.write_all_at(zeros.get(..size).unwrap_or_default(), position)?;
        let size = u64::try_from(size).unwrap_or(u64::MAX);
        position = position.saturating_add(size);
        left = left.saturating_sub(size);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kiln_test_files::TestDirectory;

    use super::*;

    /// File systems without holes, such as NFS before version 4.2, need this.
    #[test]
    fn zeros_fill_exactly_the_range() {
        let directory = TestDirectory::new("zeros");
        let path = directory.join("overlay");
        for size in [0, 1, ZEROS - 1, ZEROS, 2 * ZEROS + 1] {
            let mut expected = vec![7; size + 20];
            fs::write(&path, &expected).unwrap();
            let file = OpenOptions::new().write(true).open(&path).unwrap();
            write_zeros(&file, 10, u64::try_from(size).unwrap()).unwrap();
            expected[10..10 + size].fill(0);
            assert!(fs::read(&path).unwrap() == expected, "{size} bytes");
        }
    }
}
