//! The open file of an overlay and its location, also of an overlay that another process has
//! opened.

use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::Arc;

use kiln_image::{
    Alignment, AlignmentError, ImageAccess, ImageError, PageCache, check_same, lock, once_free,
    open_file,
};
use rustix::fs::{OFlags, fcntl_getfl};

use crate::DiskError;

/// The mode of an overlay file. Only the owner can access the writes of the guest.
pub(crate) const MODE: u32 = 0o600;

/// The open file of a writable overlay. It is locked while it is open.
#[derive(Debug)]
pub(super) struct OpenFile {
    /// The descriptor for the guest's writes.
    pub(super) writable: Arc<File>,
    /// The descriptor for the users of the layer after a freeze.
    pub(super) readable: Arc<File>,
    /// The alignment of requests, if both descriptors bypass the page cache of the host.
    pub(super) alignment: Option<Alignment>,
}

impl OpenFile {
    /// Opens the file with `options`.
    pub(super) fn open(
        path: &Path,
        options: &mut OpenOptions,
        page_cache: PageCache,
    ) -> Result<Self, DiskError> {
        let options = options.read(true).write(true).mode(MODE);
        let writable = open_file(options, path, page_cache)?;
        let readable = open_file(OpenOptions::new().read(true), path, page_cache)?;
        check_same(&writable, &readable)?;
        once_free(|| lock(&writable, ImageAccess::ReadWrite))?;
        let alignment = match page_cache {
            PageCache::Used => None,
            PageCache::Bypassed => Some(Alignment::of(&writable).map_err(ImageError::from)?),
        };
        Ok(Self {
            writable: Arc::new(writable),
            readable: Arc::new(readable),
            alignment,
        })
    }

    /// Checks and locks a file that another process has opened twice: once for reading and writing,
    /// and once for reading only. This method does not wait for the lock, because a confined thread
    /// may not sleep.
    pub(super) fn from_passed(writable: File, readable: File) -> Result<Self, DiskError> {
        let access = |file: &File| fcntl_getfl(file).map(|flags| flags & OFlags::ACCMODE);
        let accesses = access(&writable).and_then(|write| Ok((write, access(&readable)?)));
        let accesses = accesses.map_err(|error| ImageError::Open(error.into()))?;
        let metadata = writable.metadata().map_err(ImageError::Open)?;
        if accesses != (OFlags::RDWR, OFlags::RDONLY) || !metadata.is_file() {
            return Err(DiskError::NotAPassedOverlay);
        }
        let alignment = Alignment::of_passed(&writable);
        if PageCache::of(&readable) != PageCache::of(&writable) {
            return Err(ImageError::from(AlignmentError::NotDirect).into());
        }
        check_same(&writable, &readable)?;
        lock(&writable, ImageAccess::ReadWrite)?;
        Ok(Self {
            writable: Arc::new(writable),
            readable: Arc::new(readable),
            alignment,
        })
    }
}

/// The location of an overlay, which determines its lifetime.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OverlayLocation {
    /// A file that persists after the end of the VM.
    File(PathBuf),
    /// An unnamed file on the file system of this directory. The kernel deletes it when the last
    /// process closes it.
    Temporary(PathBuf),
}

/// The lifetime of an overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Lifetime {
    /// The overlay persists, so flushed data must be durable.
    Kept,
    /// The overlay is deleted with the VM, so neither its data nor its map needs to be durable.
    Temporary,
}

/// A new overlay for a disk of a VM that is about to be forked. The process that requests the fork
/// creates it, because the confined VM process cannot open files.
#[derive(Debug)]
pub struct NewOverlay {
    /// The location.
    pub(super) location: OverlayLocation,
    /// The empty file.
    pub(super) file: OpenFile,
}

impl NewOverlay {
    /// Creates the file, which must not exist. The caller must remove it if it stays unused.
    ///
    /// # Errors
    ///
    /// Fails if the path exists or the host refuses the file.
    pub fn create(path: &Path) -> Result<Self, DiskError> {
        Self::create_with(OverlayLocation::File(path.to_owned()), PageCache::Used)
    }

    /// Creates an unnamed file on the file system of this directory.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the file.
    pub fn create_temporary(directory: &Path) -> Result<Self, DiskError> {
        let location = OverlayLocation::Temporary(directory.to_owned());
        Self::create_with(location, PageCache::Used)
    }

    /// Creates the overlay for a disk that uses or bypasses the page cache of the host.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::create`] or [`Self::create_temporary`], or if the file system does not
    /// support direct I/O, but the disk requires it.
    pub fn create_with(
        location: OverlayLocation,
        page_cache: PageCache,
    ) -> Result<Self, DiskError> {
        let mut options = OpenOptions::new();
        let options = options.create_new(true);
        let file = match &location {
            OverlayLocation::File(path) => OpenFile::open(path, options, page_cache)?,
            OverlayLocation::Temporary(directory) => {
                // The file has a name for a moment, because not all file systems support
                // `O_TMPFILE`. The random seed of a hash table makes the name unique.
                let number = RandomState::new().hash_one(process::id());
                let path = directory.join(format!(".kiln-overlay-{number:016x}"));
                let file = OpenFile::open(&path, options, page_cache);
                // The file can exist although the open has failed.
                let removed = fs::remove_file(&path);
                let file = file?;
                removed.map_err(ImageError::Open)?;
                file
            }
        };
        Ok(Self { location, file })
    }

    /// Returns the overlay in a new file that another process has opened twice: once for reading
    /// and writing, and once for reading only. Children of the VM receive the second descriptor, so
    /// they cannot change the content for others.
    ///
    /// # Errors
    ///
    /// Fails if the descriptors do not match this description, or if the file is not empty.
    pub fn from_files(
        location: OverlayLocation,
        writable: File,
        readable: File,
    ) -> Result<Self, DiskError> {
        let PassedOverlay { location, file } =
            PassedOverlay::from_files(location, writable, readable)?;
        let metadata = file.writable.metadata().map_err(ImageError::Open)?;
        if metadata.len() != 0 {
            return Err(DiskError::NotANewOverlay);
        }
        Ok(Self { location, file })
    }

    /// Returns the location.
    #[must_use]
    pub fn location(&self) -> &OverlayLocation {
        &self.location
    }
}

/// An overlay that another process has opened, for a new disk of a confined VM process.
#[derive(Debug)]
pub struct PassedOverlay {
    /// The location.
    pub(super) location: OverlayLocation,
    /// The file, which can contain the writes of an earlier guest.
    pub(super) file: OpenFile,
}

impl PassedOverlay {
    /// Returns the overlay in a file that is open twice: once for reading and writing, and once for
    /// reading only.
    ///
    /// # Errors
    ///
    /// Fails if the descriptors do not match this description, or if another VM uses the file.
    pub fn from_files(
        location: OverlayLocation,
        writable: File,
        readable: File,
    ) -> Result<Self, DiskError> {
        let file = OpenFile::from_passed(writable, readable)?;
        Ok(Self { location, file })
    }
}

impl OverlayLocation {
    /// Returns the lifetime of an overlay at this location.
    pub(super) fn lifetime(&self) -> Lifetime {
        match self {
            Self::File(_) => Lifetime::Kept,
            Self::Temporary(_) => Lifetime::Temporary,
        }
    }
}
