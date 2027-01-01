//! An open image.

use std::fmt::{self, Display, Formatter};
use std::fs::{self, File, FileType, OpenOptions};
use std::io::{self, Seek, SeekFrom};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::sync::Arc;
use std::{iter, mem};

use kiln_direct_io::{Alignment, AlignmentError, PageCache};
use kiln_event::Event;
use kiln_units::ByteSize;
use rustix::fs::{OFlags, fcntl_getfl};

use crate::claims::{check_same, lock, once_free};
use crate::system::{check_block_devices, claim, is_location};
use crate::{FlushState, ImageError, SyncedFile, WhenInUse};

/// The access of a guest to an image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageAccess {
    /// Reads only. Other VMs can read the same file.
    ReadOnly,
    /// Reads and writes. No other VM can use the file.
    ReadWrite,
}

/// The host object that contains an image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImagePlace {
    /// A regular file.
    File,
    /// A block device.
    BlockDevice,
}

/// A raw image file or a block device. It is locked while it is open.
#[derive(Debug)]
pub struct Image {
    /// The file or block device.
    file: File,
    /// A second descriptor of a writable image: see [`Self::synced_file`].
    synced: Option<Arc<SyncedFile>>,
    /// The type of the file.
    place: ImagePlace,
    /// The exclusive claim of a block device that the guest writes to. It is separate from `file`,
    /// because other parts of the process can keep `file` open for some time after the image is
    /// dropped.
    claim: Option<File>,
    /// The access of the guest.
    access: ImageAccess,
    /// The alignment of requests, if the image bypasses the page cache of the host.
    alignment: Option<Alignment>,
}

impl ImagePlace {
    /// Returns the place for a type of file.
    fn of(kind: FileType) -> Result<Self, ImageError> {
        if kind.is_file() {
            Ok(Self::File)
        } else if kind.is_block_device() {
            check_block_devices()?;
            Ok(Self::BlockDevice)
        } else {
            Err(ImageError::WrongFileType)
        }
    }
}

impl Display for ImagePlace {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::File => "file",
            Self::BlockDevice => "block device",
        })
    }
}

impl Image {
    /// Opens an image that uses the page cache of the host.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened or is not an image, or if another VM uses it and at least
    /// one of the two writes to it.
    pub fn open(path: &Path, access: ImageAccess) -> Result<Self, ImageError> {
        Self::open_with(path, access, PageCache::Used)
    }

    /// Opens an image that uses or bypasses the page cache of the host.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::open`]. An image that bypasses the page cache must also support direct
    /// I/O, and a writable one must consist of whole blocks.
    pub fn open_with(
        path: &Path,
        access: ImageAccess,
        page_cache: PageCache,
    ) -> Result<Self, ImageError> {
        let is_writable = access == ImageAccess::ReadWrite;
        // This checks the file type before the open, because the open of a FIFO can block forever.
        let metadata = fs::metadata(path).map_err(ImageError::Open)?;
        let place = ImagePlace::of(metadata.file_type())?;
        let claim = if is_writable && place == ImagePlace::BlockDevice {
            Some(once_free(|| claim(path))?)
        } else {
            None
        };
        let mut options = OpenOptions::new();
        let file = open_file(options.read(true).write(is_writable), path, page_cache)?;
        once_free(|| lock(&file, access))?;
        let alignment = match page_cache {
            PageCache::Used => None,
            PageCache::Bypassed => Some(Alignment::of(&file)?),
        };
        let synced = if is_writable {
            let synced = File::open(path).map_err(ImageError::Open)?;
            check_same(&file, &synced)?;
            Some(SyncedFile::new(synced, false))
        } else {
            None
        };
        Self::with_files(file, synced, claim, access, alignment)
    }

    /// Returns the image in a passed file, for a process that cannot open it.
    ///
    /// Some protections of [`Self::open`] are missing:
    ///
    /// - All holders of the same open file share its lock.
    /// - The host may use the block device.
    /// - [`Self::synced_file`] is the same open file as [`Self::file`]. A failed sync by the VMM
    ///   consumes the error for the guest, so [`Self::check_flush`] fails afterwards.
    ///
    /// The image bypasses the page cache of the host if the file is open with `O_DIRECT`. A
    /// confined process cannot query the alignment of the file, so it assumes the coarsest
    /// supported one.
    ///
    /// # Errors
    ///
    /// Fails if the file is not an image, if its access mode does not allow `access`, or if another
    /// VM uses it and at least one of the two writes to it.
    pub fn from_file(
        file: File,
        access: ImageAccess,
        when_in_use: WhenInUse,
    ) -> Result<Self, ImageError> {
        let flags = fcntl_getfl(&file).map_err(|error| ImageError::Open(error.into()))?;
        let is_writable = access == ImageAccess::ReadWrite;
        let is_fit = match flags & OFlags::ACCMODE {
            // Linux ignores the position of a write to a file in append mode.
            OFlags::RDWR => !is_writable || !flags.contains(OFlags::APPEND),
            OFlags::RDONLY => !is_writable && !is_location(flags),
            _ => false,
        };
        if !is_fit {
            return Err(ImageError::WrongAccess);
        }
        match when_in_use {
            WhenInUse::Wait => once_free(|| lock(&file, access))?,
            WhenInUse::Refuse => lock(&file, access)?,
        }
        let alignment = Alignment::of_passed(&file);
        let synced = is_writable.then(|| file.try_clone()).transpose();
        let synced = synced.map_err(ImageError::Open)?;
        let synced = synced.map(|file| SyncedFile::new(file, true));
        Self::with_files(file, synced, None, access, alignment)
    }

    /// Returns the image in these files, after locking them.
    fn with_files(
        file: File,
        synced: Option<SyncedFile>,
        claim: Option<File>,
        access: ImageAccess,
        alignment: Option<Alignment>,
    ) -> Result<Self, ImageError> {
        let metadata = file.metadata().map_err(ImageError::Open)?;
        let place = ImagePlace::of(metadata.file_type())?;
        let size = size_of(&file)?;
        if size == ByteSize::ZERO {
            return Err(ImageError::Empty);
        }
        let image = Self {
            file,
            synced: synced.map(Arc::new),
            place,
            claim,
            access,
            alignment,
        };
        image.check_blocks(size)?;
        Ok(image)
    }

    /// Checks that the image can have this size. A write to an incomplete last block would extend
    /// the file.
    ///
    /// # Errors
    ///
    /// Fails if the guest writes to the image without the page cache, and `size` is not a multiple
    /// of the block size.
    pub fn check_blocks(&self, size: ByteSize) -> Result<(), ImageError> {
        match self.alignment {
            Some(alignment)
                if self.access == ImageAccess::ReadWrite && !alignment.divides(size.as_u64()) =>
            {
                Err(ImageError::PartialBlock {
                    size,
                    block: alignment.block_size(),
                })
            }
            _ => Ok(()),
        }
    }

    /// Returns the same image for this or another process. The lock ends when both are closed.
    ///
    /// # Errors
    ///
    /// Fails if this process has too many open files.
    pub fn share(&self) -> Result<Self, ImageError> {
        Ok(Self {
            file: self.file.try_clone().map_err(ImageError::Open)?,
            synced: self.synced.clone(),
            place: self.place,
            claim: None,
            access: self.access,
            alignment: self.alignment,
        })
    }

    /// Returns the file.
    #[must_use]
    pub fn file(&self) -> &File {
        &self.file
    }

    /// Returns the descriptor with which the VMM makes the writes of the guest durable, for example
    /// for a snapshot. A read-only image has none.
    ///
    /// Linux reports a write error once for each open file. A sync through [`Self::file`] would
    /// consume the error, and the next flush of the guest would succeed although data was lost.
    #[must_use]
    pub fn synced_file(&self) -> Option<&Arc<SyncedFile>> {
        self.synced.as_ref()
    }

    /// Makes the writes of the guest durable with `sync`, for a flush of the guest. The guest must
    /// learn of an error. If the guest and the VMM share the open file, this method also waits for
    /// the end of a sync by the VMM.
    ///
    /// # Errors
    ///
    /// Fails if `sync` fails, or like [`Self::check_flush`].
    pub fn flush_with(&self, sync: impl FnOnce(&File) -> io::Result<()>) -> io::Result<()> {
        let confirmed = || {
            let synced = self.synced.as_ref();
            synced.map_or(Ok(()), |synced| synced.confirm_flush())
        };
        let flushed = sync(&self.file).and_then(|()| confirmed());
        flushed.inspect_err(|_| self.note_failed_flush())
    }

    /// Records a failed flush of the guest. Syncs by the VMM fail from now on, because the writes
    /// of the guest may be lost, and the host does not report the error again. Later flushes of the
    /// guest can succeed, because the guest has learned of the failure.
    pub fn note_failed_flush(&self) {
        if let Some(synced) = &self.synced {
            synced.note_failed_flush();
        }
    }

    /// Checks that no sync by the VMM and no flush of the guest has failed.
    ///
    /// # Errors
    ///
    /// Fails if the image may lack writes of the guest.
    pub fn check_syncs(&self) -> io::Result<()> {
        self.synced
            .as_ref()
            .map_or(Ok(()), |synced| synced.check_syncs())
    }

    /// Records that a flush of the guest has failed, but that the guest receives no response. The
    /// host does not report the error again, so [`Self::check_flush`] fails from now on.
    pub fn note_unanswered_failure(&self) {
        if let Some(synced) = &self.synced {
            synced.note_unanswered_failure();
        }
    }

    /// Checks after a successful flush of the guest that neither a sync through
    /// [`Self::synced_file`] nor a flush without a response has consumed an error that the flush
    /// must report. This is unconfirmed while such a sync is in flight. `wakeup` is then signalled
    /// at its end, and the caller must check again.
    ///
    /// # Errors
    ///
    /// Fails if such a sync or flush has failed.
    pub fn check_flush(&self, wakeup: Option<&Arc<Event>>) -> io::Result<FlushState> {
        self.synced
            .as_ref()
            .map_or(Ok(FlushState::Durable), |synced| synced.check_flush(wakeup))
    }

    /// Returns whether the flushes of the guest and the syncs by the VMM use the same open file, so
    /// that [`Self::check_flush`] may have to wait.
    #[must_use]
    pub fn shares_open_file(&self) -> bool {
        let synced = self.synced.as_ref();
        synced.is_some_and(|synced| synced.serves_guest())
    }

    /// Returns all open files of the image, except the claim, which is not inherited by the
    /// children of a fork.
    pub fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        let synced = self.synced.iter().map(|file| file.as_fd());
        iter::once(self.file.as_fd()).chain(synced)
    }

    /// Returns the type of the file.
    #[must_use]
    pub fn place(&self) -> ImagePlace {
        self.place
    }

    /// Returns the access of the guest.
    #[must_use]
    pub fn access(&self) -> ImageAccess {
        self.access
    }

    /// Returns whether the image uses the page cache of the host.
    #[must_use]
    pub fn page_cache(&self) -> PageCache {
        match self.alignment {
            Some(_) => PageCache::Bypassed,
            None => PageCache::Used,
        }
    }

    /// Returns the image if it bypasses the page cache of the host, or if `page_cache` does not
    /// require this. The flags of a passed file cannot be changed, because its sender shares them.
    ///
    /// # Errors
    ///
    /// Fails if the image uses the page cache, but must not.
    pub fn suited_to(self, page_cache: PageCache) -> Result<Self, ImageError> {
        match (page_cache, self.page_cache()) {
            (PageCache::Bypassed, PageCache::Used) => Err(AlignmentError::NotDirect.into()),
            _ => Ok(self),
        }
    }

    /// Returns the alignment of requests, if the image bypasses the page cache of the host.
    #[must_use]
    pub fn alignment(&self) -> Option<Alignment> {
        self.alignment
    }

    /// Returns the current size.
    ///
    /// # Errors
    ///
    /// Fails if the host does not return the size.
    pub fn size(&self) -> Result<ByteSize, ImageError> {
        size_of(&self.file)
    }

    /// Ends the exclusive claim of a block device. The lock remains.
    pub fn release_claim(&mut self) {
        self.claim = None;
    }

    /// Unlocks the file, although a descriptor of it may stay open for a while. If other processes
    /// share the image, this unlocks it for them too.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the operation.
    pub fn unlock(&self) -> io::Result<()> {
        self.file.unlock()
    }

    /// Unlocks the file for a VM on another host, which continues to use it. An image that is only
    /// read stays locked: the other VM shares such a lock, and so can a fork of this VM, which
    /// still needs it.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the operation.
    pub fn unlock_for_successor(&self) -> io::Result<()> {
        match self.access {
            ImageAccess::ReadOnly => Ok(()),
            ImageAccess::ReadWrite => self.unlock(),
        }
    }

    /// Locks the file again after [`Self::unlock_for_successor`], without a wait.
    ///
    /// # Errors
    ///
    /// Fails if another VM uses the image, and at least one of the two writes to it.
    pub fn lock_again(&self) -> Result<(), ImageError> {
        lock(&self.file, self.access)
    }

    /// Keeps a block device claimed until this process ends.
    pub fn keep_claimed(&mut self) {
        mem::forget(self.claim.take());
    }
}

/// Opens a file of a disk with these options, and with or without the page cache of the host.
///
/// # Errors
///
/// Fails if the file cannot be opened, or if its file system refuses direct I/O.
pub fn open_file(
    options: &mut OpenOptions,
    path: &Path,
    page_cache: PageCache,
) -> Result<File, ImageError> {
    let file = page_cache.apply_to(options).open(path);
    file.map_err(|error| match page_cache.cause_of(&error) {
        Some(cause) => cause.into(),
        None => ImageError::Open(error),
    })
}

/// Returns the size of a file or block device. The metadata of a block device do not contain it.
fn size_of(mut file: &File) -> Result<ByteSize, ImageError> {
    let size = file.seek(SeekFrom::End(0)).map_err(ImageError::Size)?;
    Ok(ByteSize::from_bytes(size))
}

#[cfg(test)]
mod tests;
