//! The directory with the converted images.
//!
//! The directory contains these files:
//!
//! | File | Contents |
//! |---|---|
//! | `sha256-DIGEST-vN.ext4` | the disk of an image, in version N of the format |
//! | `sha256-DIGEST-vN.json` | the [`Record`] of the image |
//! | `names.json` | the names of the images |
//! | `lock` | the locks |
//! | `partial-*` | disks that are being written |
//! | `layer-sha256-DIGEST` | layers that are being downloaded, or whose download was interrupted |
//! | `vms/` | records and overlays of VMs, which the store does not use |
//!
//! Several commands can use the store at the same time, and each can be killed at any time. A disk
//! gets its final name only when it is complete and durable, so every disk with such a name is
//! usable. All other changes happen while the store is locked. The user can remove any file at any
//! time, and the next import creates it again.

mod locks;
mod names;
mod partial_file;
mod partial_layer;
mod record;

use std::fs::{self, DirBuilder, File, Metadata, Permissions, TryLockError};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::{env, iter};

use kiln_oci_image::{Digest, FORMAT_VERSION, Image, ImageConfiguration, ImageReference};
use kiln_units::ByteSize;
use rustix::io::Errno;

use crate::error::StoreError;
use locks::Lock;
use names::Names;
use partial_file::PartialFile;
use partial_layer::MAX_KEPT_SIZE;
pub(crate) use partial_layer::PartialLayer;
use record::{DiskName, Record};

/// The store of the superuser. Its VMs are services of the host rather than those of a person.
const SYSTEM_DIRECTORY: &str = "/var/lib/kiln/images";

/// The environment variable with the directory of the store.
const DIRECTORY_VARIABLE: &str = "KILN_IMAGES";

/// The name of the directory for the files of VMs.
const VM_DIRECTORY: &str = "vms";

/// The size of the unit in which the kernel counts the storage of a file.
const STORAGE_UNIT: u64 = 512;

/// The extension of a document until it is complete.
const UNFINISHED: &str = "new";

/// A directory with converted images.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageStore {
    /// The absolute path. The directory may not exist yet.
    directory: PathBuf,
}

/// An image in the store.
#[derive(Clone, Debug)]
pub struct StoredImage {
    /// The digest of the image.
    pub digest: Digest,
    /// The names, sorted.
    pub names: Vec<ImageReference>,
    /// The absolute path of the disk, an ext4 filesystem in a read-only file.
    pub disk: PathBuf,
    /// The size of the disk, including its free space.
    pub size: ByteSize,
    /// The storage that the disk occupies on the host.
    pub storage: ByteSize,
    /// The time of the import, as in RFC 3339.
    pub imported: String,
    /// The settings with which the author of the image wants its program to run.
    pub configuration: ImageConfiguration,
}

/// The effect of [`ImageStore::remove`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Removed {
    /// The image has other names, and only this one was removed.
    Name,
    /// The image was removed.
    Image,
}

impl ImageStore {
    /// Returns the store of the current user: the directory in `KILN_IMAGES`, or the default one.
    ///
    /// # Errors
    ///
    /// Fails if the user has no home directory.
    pub fn of_user() -> Result<Self, StoreError> {
        if let Some(path) = env::var_os(DIRECTORY_VARIABLE).filter(|path| !path.is_empty()) {
            let directory = std::path::absolute(&path);
            return Ok(Self::new(
                directory.map_err(StoreError::about(Path::new(&path)))?,
            ));
        }
        // The XDG specification requires that a relative path is ignored.
        let variable = |name| {
            let path = env::var_os(name).map(PathBuf::from);
            path.filter(|path| path.is_absolute())
        };
        let is_superuser = rustix::process::geteuid().is_root();
        let directory = is_superuser
            .then(|| SYSTEM_DIRECTORY.into())
            .or_else(|| Some(variable("XDG_DATA_HOME")?.join("kiln/images")))
            .or_else(|| Some(variable("HOME")?.join(".local/share/kiln/images")));
        directory.map(Self::new).ok_or(StoreError::NoHome)
    }

    /// Returns the name and the value of the environment variable that selects this store in
    /// another process, whatever its working directory.
    #[must_use]
    pub fn environment(&self) -> (&'static str, &Path) {
        (DIRECTORY_VARIABLE, &self.directory)
    }

    /// Returns the store in a directory with an absolute path.
    #[must_use]
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }

    /// Returns the absolute path of the store.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Returns the directory for the files of VMs: their records, and the overlays of VMs from
    /// images. The store does not create or change it.
    #[must_use]
    pub fn vm_directory(&self) -> PathBuf {
        self.directory.join(VM_DIRECTORY)
    }

    /// Returns the store whose [`ImageStore::vm_directory`] is `directory`, or `None` if no store
    /// has this directory. The store may not exist.
    #[must_use]
    pub fn of_vm_directory(directory: &Path) -> Option<Self> {
        let is_vm_directory = directory.is_absolute() && directory.ends_with(VM_DIRECTORY);
        let store = directory.parent().filter(|_| is_vm_directory)?;
        Some(Self::new(store.to_owned()))
    }

    /// Returns whether a path has the file name of a disk in a store. The disk may not exist.
    #[must_use]
    pub fn is_disk_name(path: &Path) -> bool {
        let name = path.file_name().and_then(|name| name.to_str());
        name.and_then(DiskName::of_disk).is_some()
    }

    /// Adds an image with names, unless the store already contains it. `write` writes the disk to
    /// an empty file. A name that another image has moves to this one.
    ///
    /// If another process adds the same image, this function waits for its result.
    ///
    /// # Errors
    ///
    /// Fails if `write` fails, if the store cannot be written, or if `is_wanted` returns false
    /// during the wait for another process.
    pub fn add(
        &self,
        image: &Image,
        names: &[ImageReference],
        is_wanted: &dyn Fn() -> bool,
        write: impl FnOnce(&File) -> Result<(), StoreError>,
    ) -> Result<StoredImage, StoreError> {
        let name = DiskName {
            digest: *image.digest(),
            format: FORMAT_VERSION,
        };
        self.create_directory()?;
        let _conversion = Lock::of_image(&self.directory, &name.digest, is_wanted)?;
        if self.record(&name).is_none() {
            let partial = self.partial_file()?;
            write(&partial.file)?;
            self.finish(partial, &name, Record::new(image))?;
        }
        let _lock = Lock::of_store(&self.directory)?;
        // Another command may have removed the image in the meantime.
        let missing = || StoreError::NotFound(name.digest.to_string());
        let (record, disk) = self.record(&name).ok_or_else(missing)?;
        let mut all_names = self.names()?;
        all_names.add(names, name.digest);
        all_names.write(&self.directory)?;
        Ok(self.stored(&name, record, &disk, &all_names))
    }

    /// Moves a complete disk to its final place.
    fn finish(
        &self,
        partial: PartialFile,
        name: &DiskName,
        record: Record,
    ) -> Result<(), StoreError> {
        let path = partial.path.clone();
        let failed = StoreError::about(&path);
        // No VM may write to a disk that others share.
        let read_only = Permissions::from_mode(0o444);
        partial.file.set_permissions(read_only).map_err(&failed)?;
        let metadata = partial.file.metadata().map_err(&failed)?;
        let record = Record {
            size: metadata.len(),
            ..record
        };
        // After a crash of the host, a disk with its final name must be complete.
        kiln_file_sync::sync_all(&partial.file).map_err(&failed)?;
        let _lock = Lock::of_store(&self.directory)?;
        // The disk comes last, because an image without a disk does not exist.
        write_document(&name.record(&self.directory), &record)?;
        let disk = name.disk(&self.directory);
        partial.rename(&disk).map_err(StoreError::about(&disk))?;
        sync_directory(&self.directory).map_err(StoreError::about(&self.directory))
    }

    /// Returns all images, sorted by their names. Images without a name come last.
    ///
    /// # Errors
    ///
    /// Fails if the store cannot be read.
    pub fn images(&self) -> Result<Vec<StoredImage>, StoreError> {
        let names = self.names()?;
        let mut images = Vec::new();
        for name in self.disks()? {
            // Another command can remove an image at any time.
            if let Some((record, disk)) = self.record(&name) {
                images.push(self.stored(&name, record, &disk, &names));
            }
        }
        images.sort_by(|one: &StoredImage, other| {
            let key = |image: &StoredImage| (image.names.is_empty(), image.names.first().cloned());
            key(one).cmp(&key(other)).then(one.disk.cmp(&other.disk))
        });
        Ok(images)
    }

    /// Returns the image with a name, a digest or the start of a digest.
    ///
    /// # Errors
    ///
    /// Fails if there is no such image, or if several images match.
    pub fn find(&self, name: &str) -> Result<StoredImage, StoreError> {
        // Another command adds a disk before its name, so the names come first here.
        let names = self.names()?;
        let images = self.images()?;
        let digest = names.resolve(name, &images)?;
        // A disk in an older version of the format is as good, and is still there after an update
        // of Kiln.
        let versions = images.into_iter().filter(|image| image.digest == digest);
        let newest = versions.max_by(|one, other| one.imported.cmp(&other.imported));
        newest.ok_or_else(|| StoreError::NotFound(name.to_owned()))
    }

    /// Removes a name of an image, or the image itself if this is its only name or a digest.
    /// `user_of` returns who uses a disk, if anyone does. A disk that a running VM has opened
    /// cannot be removed in any case.
    ///
    /// # Errors
    ///
    /// Fails if there is no such image, if several images match, if the image is in use, or if a
    /// file cannot be removed.
    pub fn remove(
        &self,
        name: &str,
        user_of: &dyn Fn(&Path) -> Option<String>,
    ) -> Result<Removed, StoreError> {
        if !self.directory.is_dir() {
            return Err(StoreError::NotFound(name.to_owned()));
        }
        let _lock = Lock::of_store(&self.directory)?;
        self.remove_abandoned_files()?;
        let mut names = self.names()?;
        let digest = names.resolve(name, &self.images()?)?;
        if names.remove_one_of_several(name, &digest) {
            names.write(&self.directory)?;
            return Ok(Removed::Name);
        }
        let mut disks = self.disks()?;
        disks.retain(|disk| disk.digest == digest);
        // This also keeps other programs from opening the disks until they are removed.
        let mut claims = Vec::new();
        for disk in &disks {
            let path = disk.disk(&self.directory);
            let user = user_of(&path);
            let user = match claim(&path).map_err(StoreError::about(&path))? {
                Some(claim) => {
                    claims.push(claim);
                    user
                }
                None => user.or_else(|| Some("a running VM".to_owned())),
            };
            if let Some(user) = user {
                let image = name.to_owned();
                return Err(StoreError::InUse { image, user });
            }
        }
        names.remove_all(&digest);
        names.write(&self.directory)?;
        for disk in &disks {
            remove_file(&disk.disk(&self.directory))?;
            remove_file(&disk.record(&self.directory))?;
        }
        Ok(Removed::Image)
    }

    /// Returns a new file without a name. Its storage is free as soon as it is closed.
    pub(crate) fn temporary_file(&self) -> Result<File, StoreError> {
        self.create_directory()?;
        let partial = self.partial_file()?;
        let file = partial.file.try_clone();
        file.map_err(StoreError::about(&partial.path))
    }

    /// Creates the directory, to which only the current user has access.
    fn create_directory(&self) -> Result<(), StoreError> {
        let mut builder = DirBuilder::new();
        let result = builder.recursive(true).mode(0o700).create(&self.directory);
        result.map_err(StoreError::about(&self.directory))
    }

    /// Creates a file for a disk.
    fn partial_file(&self) -> Result<PartialFile, StoreError> {
        let _lock = Lock::of_store(&self.directory)?;
        self.remove_abandoned_files()?;
        PartialFile::create(&self.directory)
    }

    /// Removes the files of commands that were killed, except for layers whose download can be
    /// continued. The caller has locked the store.
    fn remove_abandoned_files(&self) -> Result<(), StoreError> {
        for entry in self.entries()? {
            let path = self.directory.join(&entry);
            // A disk that cannot be checked still needs its record.
            let is_orphaned_record = DiskName::of_record(&entry)
                .is_some_and(|name| matches!(name.disk(&self.directory).try_exists(), Ok(false)));
            // Only a command that has locked the store writes a document.
            let is_abandoned = is_orphaned_record
                || is_unfinished_document(&entry)
                || PartialFile::is_abandoned(&path, &entry);
            // The user can select a directory that also contains other things.
            if is_abandoned && fs::symlink_metadata(&path).is_ok_and(|file| file.is_file()) {
                remove_file(&path)?;
            }
        }
        self.remove_unused_layers(MAX_KEPT_SIZE)
    }

    /// Returns the names of all files in the directory.
    fn entries(&self) -> Result<Vec<String>, StoreError> {
        let failed = StoreError::about(&self.directory);
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(failed(error)),
        };
        let mut names = Vec::new();
        for entry in entries {
            // The store creates only names in UTF-8.
            names.extend(entry.map_err(&failed)?.file_name().into_string());
        }
        Ok(names)
    }

    /// Returns all disks, including those without a record.
    fn disks(&self) -> Result<Vec<DiskName>, StoreError> {
        let entries = self.entries()?;
        Ok(entries
            .iter()
            .filter_map(|name| DiskName::of_disk(name))
            .collect())
    }

    /// Returns the record of an image and the metadata of its disk, unless the image is missing or
    /// damaged.
    fn record(&self, name: &DiskName) -> Option<(Record, Metadata)> {
        let record = fs::read(name.record(&self.directory)).ok()?;
        let record: Record = serde_json::from_slice(&record).ok()?;
        let disk = fs::metadata(name.disk(&self.directory)).ok()?;
        (disk.is_file() && disk.len() == record.size).then_some((record, disk))
    }

    /// Returns whether the store has the disk of an image in the current version of the format.
    pub(crate) fn has_current_disk(&self, digest: Digest) -> bool {
        let format = FORMAT_VERSION;
        self.record(&DiskName { digest, format }).is_some()
    }

    /// Returns the names of all images.
    fn names(&self) -> Result<Names, StoreError> {
        Names::read(&self.directory)
    }

    /// Returns the description of an image.
    fn stored(
        &self,
        name: &DiskName,
        record: Record,
        disk: &Metadata,
        names: &Names,
    ) -> StoredImage {
        StoredImage {
            digest: name.digest,
            names: names.of(&name.digest),
            disk: name.disk(&self.directory),
            size: ByteSize::from_bytes(disk.len()),
            storage: ByteSize::from_bytes(disk.blocks().saturating_mul(STORAGE_UNIT)),
            imported: record.imported,
            configuration: record.configuration,
        }
    }
}

/// Locks a disk as its only user. Returns nothing if a VM has opened it.
fn claim(path: &Path) -> io::Result<Option<File>> {
    let mut file = open_for_lock(path)?;
    let mut locked = file.try_lock();
    if let Err(TryLockError::Error(error)) = &locked
        && error.raw_os_error() == Some(Errno::BADF.raw_os_error())
    {
        // The user of the disk could be on another host.
        file = open_read_only_file_for_writing(path)?;
        locked = file.try_lock();
    }
    match locked {
        Err(TryLockError::WouldBlock) => Ok(None),
        // Not every network file system supports the lock.
        Ok(()) | Err(TryLockError::Error(_)) => Ok(Some(file)),
    }
}

/// Opens a file for a check of its lock. NFS refuses an exclusive lock through a file that is open
/// only for reading. Disks are read-only, so only root can open them for writing.
fn open_for_lock(path: &Path) -> io::Result<File> {
    let file = File::options().read(true).write(true).open(path);
    file.or_else(|_| File::open(path))
}

/// Opens a file for writing that not even its owner may write. The file is read-only again
/// afterwards.
fn open_read_only_file_for_writing(path: &Path) -> io::Result<File> {
    let permissions = fs::metadata(path)?.permissions();
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    let file = File::options().read(true).write(true).open(path);
    fs::set_permissions(path, permissions)?;
    file
}

/// Returns whether a file is a document of the store that a command has not completed.
fn is_unfinished_document(name: &str) -> bool {
    let document = name.strip_suffix(UNFINISHED);
    let document = document.map(|start| format!("{start}json"));
    document.is_some_and(|name| name == names::FILE || DiskName::of_record(&name).is_some())
}

/// Removes a file, unless the user has already done so.
fn remove_file(path: &Path) -> Result<(), StoreError> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(StoreError::about(path)(error)),
        _ => Ok(()),
    }
}

/// Makes the names of new files in a directory durable.
fn sync_directory(directory: &Path) -> io::Result<()> {
    kiln_file_sync::sync_all(&File::open(directory)?)
}

/// Replaces a JSON document in the store. A reader finds the old or the new one, and never a part
/// of one, also after a crash of the host. The caller has locked the store.
fn write_document(path: &Path, document: &impl serde::Serialize) -> Result<(), StoreError> {
    let unfinished = path.with_extension(UNFINISHED);
    let write = || {
        let mut content = serde_json::to_vec_pretty(document)?;
        content.extend(iter::once(b'\n'));
        fs::write(&unfinished, content)?;
        kiln_file_sync::sync_all(&File::open(&unfinished)?)?;
        fs::rename(&unfinished, path)?;
        path.parent().map_or(Ok(()), sync_directory)
    };
    write().map_err(|error| {
        // Otherwise, the next import removes the file.
        let _ = fs::remove_file(&unfinished);
        StoreError::about(path)(error)
    })
}

#[cfg(test)]
mod tests;
