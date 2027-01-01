//! The removal of images, and of files that killed commands have left behind.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use super::disk_lock::claim;
use super::locks::Lock;
use super::names;
use super::partial_file::PartialFile;
use super::partial_layer::MAX_KEPT_SIZE;
use super::record::DiskName;
use super::{ImageStore, UNFINISHED};
use crate::error::StoreError;

/// The effect of [`ImageStore::remove`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Removed {
    /// The image has other names, and only this one was removed.
    Name,
    /// The image was removed.
    Image,
}

impl ImageStore {
    /// Removes a name of an image, or the image itself if this is its only name or a digest.
    /// A damaged image can be removed like any other.
    ///
    /// `user_of` returns who uses a disk, if anyone does. While it searches, no VM can open the
    /// disk, and [`ImageStore::lock`] waits. Therefore it also finds a VM that was created just
    /// before. A disk that a running VM has opened cannot be removed in any case.
    ///
    /// # Errors
    ///
    /// Fails if there is no such image, if several images match, if the image is in use, if a file
    /// cannot be removed, or if `user_of` fails.
    pub fn remove<E: From<StoreError>>(
        &self,
        name: &str,
        user_of: impl Fn(&Path) -> Result<Option<String>, E>,
    ) -> Result<Removed, E> {
        if !self.directory.is_dir() {
            return Err(StoreError::NotFound(name.to_owned()).into());
        }
        let _lock = Lock::of_store(&self.directory)?;
        self.remove_abandoned_files()?;
        let mut names = self.names()?;
        let mut disks = self.disks()?;
        let digest = names.resolve(name, &disks)?;
        if names.remove_one_of_several(name, &digest) {
            names.write(&self.directory)?;
            return Ok(Removed::Name);
        }
        disks.retain(|disk| disk.digest == digest);
        // This also keeps other programs from opening the disks until they are removed.
        let mut claims = Vec::new();
        for disk in &disks {
            let path = disk.disk(&self.directory);
            let claim = claim(&path).map_err(StoreError::about(&path))?;
            let is_open = claim.is_none();
            claims.extend(claim);
            let user = user_of(&path)?;
            if let Some(user) = user.or_else(|| is_open.then(|| "a running VM".to_owned())) {
                let image = name.to_owned();
                return Err(StoreError::InUse { image, user }.into());
            }
        }
        for disk in &disks {
            remove_file(&disk.disk(&self.directory))?;
            remove_file(&disk.record(&self.directory))?;
        }
        // The names come last, because a full disk has no room for them before. If this command is
        // killed first, they belong to no image. The storage is free only after the last close.
        drop(claims);
        names.remove_all(&digest);
        names.write(&self.directory)?;
        Ok(Removed::Image)
    }

    /// Removes the files of commands that were killed, except for layers whose download can be
    /// continued. The caller has locked the store.
    pub(super) fn remove_abandoned_files(&self) -> Result<(), StoreError> {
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
}

/// Returns whether a file is a document of the store that a command has not completed.
fn is_unfinished_document(name: &str) -> bool {
    let document = name.strip_suffix(UNFINISHED);
    let document = document.map(|start| format!("{start}json"));
    document.is_some_and(|name| name == names::FILE || DiskName::of_record(&name).is_some())
}

/// Removes a file, unless the user has already done so.
pub(super) fn remove_file(path: &Path) -> Result<(), StoreError> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(StoreError::about(path)(error)),
        _ => Ok(()),
    }
}
