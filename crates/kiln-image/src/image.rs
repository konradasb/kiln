//! An open image.

use std::fmt::{self, Display, Formatter};
use std::fs::{self, File, FileType, OpenOptions};
use std::io::{self, Seek, SeekFrom};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::sync::Arc;
use std::{iter, mem};

use kiln_units::ByteSize;
use rustix::fs::{OFlags, fcntl_getfl};

use crate::claims::{check_same, claim, lock, once_free};
use crate::{ImageError, WhenInUse};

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
    synced: Option<Arc<File>>,
    /// The type of the file.
    place: ImagePlace,
    /// The exclusive claim of a block device that the guest writes to. It is separate from `file`,
    /// because other parts of the process can keep `file` open for some time after the image is
    /// dropped.
    claim: Option<File>,
    /// The access of the guest.
    access: ImageAccess,
}

impl ImagePlace {
    /// Returns the place for a type of file.
    fn of(kind: FileType) -> Result<Self, ImageError> {
        if kind.is_file() {
            Ok(Self::File)
        } else if kind.is_block_device() {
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
    /// Opens an image.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened or is not an image, or if another VM uses it and at least
    /// one of the two writes to it.
    pub fn open(path: &Path, access: ImageAccess) -> Result<Self, ImageError> {
        let is_writable = access == ImageAccess::ReadWrite;
        // This checks the file type before the open, because the open of a FIFO can block forever.
        let metadata = fs::metadata(path).map_err(ImageError::Open)?;
        let place = ImagePlace::of(metadata.file_type())?;
        let claim = if is_writable && place == ImagePlace::BlockDevice {
            Some(once_free(|| claim(path))?)
        } else {
            None
        };
        let options = OpenOptions::new().read(true).write(is_writable).open(path);
        let file = options.map_err(ImageError::Open)?;
        once_free(|| lock(&file, access))?;
        let synced = if is_writable {
            let synced = File::open(path).map_err(ImageError::Open)?;
            check_same(&file, &synced)?;
            Some(synced)
        } else {
            None
        };
        Self::with_files(file, synced, claim, access)
    }

    /// Returns the image in a passed file, for a process that cannot open it.
    ///
    /// Some protections of [`Self::open`] are missing:
    ///
    /// - All holders of the same open file share its lock.
    /// - The host may use the block device.
    /// - [`Self::synced_file`] is the same open file as [`Self::file`].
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
            OFlags::RDONLY => !is_writable && !flags.contains(OFlags::PATH),
            _ => false,
        };
        if !is_fit {
            return Err(ImageError::WrongAccess);
        }
        match when_in_use {
            WhenInUse::Wait => once_free(|| lock(&file, access))?,
            WhenInUse::Refuse => lock(&file, access)?,
        }
        let synced = is_writable.then(|| file.try_clone()).transpose();
        Self::with_files(file, synced.map_err(ImageError::Open)?, None, access)
    }

    /// Returns the image in these files, after locking them.
    fn with_files(
        file: File,
        synced: Option<File>,
        claim: Option<File>,
        access: ImageAccess,
    ) -> Result<Self, ImageError> {
        let metadata = file.metadata().map_err(ImageError::Open)?;
        let place = ImagePlace::of(metadata.file_type())?;
        if size_of(&file)? == ByteSize::ZERO {
            return Err(ImageError::Empty);
        }
        Ok(Self {
            file,
            synced: synced.map(Arc::new),
            place,
            claim,
            access,
        })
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
    pub fn synced_file(&self) -> Option<&Arc<File>> {
        self.synced.as_ref()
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

    /// Locks the file again after [`Self::unlock`], without a wait.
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

/// Returns the size of a file or block device. The metadata of a block device do not contain it.
fn size_of(mut file: &File) -> Result<ByteSize, ImageError> {
    let size = file.seek(SeekFrom::End(0)).map_err(ImageError::Size)?;
    Ok(ByteSize::from_bytes(size))
}

#[cfg(test)]
mod tests;
