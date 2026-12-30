//! The files of a VM from a container image: its initramfs, and the overlay of its root disk.
//!
//! They are next to the images, and not in the runtime directory, which is in memory. A VM can
//! therefore be stopped and started again without a loss of data. `kiln rm` removes them. The
//! directory of a VM also contains its record, from which it is listed after a restart of the host.

use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use kiln_error_codes::ErrorCode;
use kiln_image_store::ImageStore;
use kiln_spec::{DiskSpec, VmSpec};

use super::ROOT_DISK;
use crate::failure::Failure;
use crate::image;
use crate::runtime_directory::RECORD;

/// The initramfs.
const INITRAMFS: &str = "initramfs.cpio";

/// The overlay of the root disk.
const OVERLAY: &str = "root.overlay";

/// The files of a VM.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct VmFiles {
    /// The image store that contains the files.
    store: ImageStore,
    /// The name of the VM, which is that of its directory.
    name: String,
}

impl VmFiles {
    /// Returns the files of the VM with this name in a store.
    pub(crate) fn of(store: ImageStore, name: &str) -> Self {
        Self {
            store,
            name: name.to_owned(),
        }
    }

    /// Returns the files in a store that a VM with this spec needs. After a fork, they include
    /// those of its parent, whose overlay is a layer of the disks of both VMs.
    pub(crate) fn needed_by(spec: &VmSpec, store: &ImageStore) -> Vec<Self> {
        let parent = store.vm_directory();
        let disks = spec.disks.iter();
        let overlays = disks.flat_map(|disk| disk.overlay.iter().chain(&disk.layers));
        let mut all = Vec::new();
        for path in spec.boot.initramfs.iter().chain(overlays) {
            let Ok(inner) = path.strip_prefix(&parent) else {
                continue;
            };
            if let Some(Component::Normal(name)) = inner.components().next() {
                let files = Self::of(store.clone(), &name.to_string_lossy());
                if !all.contains(&files) {
                    all.push(files);
                }
            }
        }
        all
    }

    /// Returns the IDs of the disks in a spec whose overlay Kiln has created in a store. After a
    /// fork, the overlay has another file name.
    pub(crate) fn disks_in(spec: &VmSpec, store: &ImageStore) -> Vec<String> {
        let parent = store.vm_directory();
        let is_own = |overlay: &PathBuf| overlay.starts_with(&parent);
        let disks = spec.disks.iter();
        let disks = disks.filter(|disk| disk.overlay.as_ref().is_some_and(is_own));
        disks.filter_map(|disk| disk.id.clone()).collect()
    }

    /// Returns the IDs of the disks in a spec whose temporary overlay Kiln has placed in the
    /// directory of a store for the files of all VMs.
    pub(super) fn temporary_disks_in(spec: &VmSpec, store: &ImageStore) -> Vec<String> {
        let parent = store.vm_directory();
        let disks = spec.disks.iter();
        let disks = disks.filter(|disk| disk.temporary_overlay.as_ref() == Some(&parent));
        disks.filter_map(|disk| disk.id.clone()).collect()
    }

    /// Returns the path of the initramfs in a spec if Kiln has created it in a store.
    pub(super) fn initramfs_in<'spec>(
        spec: &'spec VmSpec,
        store: &ImageStore,
    ) -> Option<&'spec Path> {
        let path = spec.boot.initramfs.as_deref()?;
        let name = path.parent()?.file_name()?.to_str()?;
        let files = Self::of(store.clone(), name);
        (files.initramfs() == path).then_some(path)
    }

    /// Returns the store in which Kiln has created the initramfs in a spec from a snapshot, which
    /// can be that of another user or host. Returns `None` if the user may have chosen the path.
    ///
    /// The paths in the spec are the only evidence. A path of the user can look like the initramfs
    /// of Kiln. The root disk must therefore also have the name of a converted image. The image can
    /// be in another store, because a restored VM does not copy it.
    pub(super) fn original_store(spec: &VmSpec) -> Option<ImageStore> {
        let is_root = |disk: &&DiskSpec| disk.id.as_deref() == Some(ROOT_DISK);
        let root = spec.disks.iter().find(is_root)?;
        let directory = spec.boot.initramfs.as_deref()?.parent()?.parent()?;
        let store = ImageStore::of_vm_directory(directory)?;
        let is_own = ImageStore::is_disk_name(&root.path);
        (is_own && Self::initramfs_in(spec, &store).is_some()).then_some(store)
    }

    /// Returns the files in the directory of the VM with this name, if there is one. Without a VM,
    /// only the environment determines the store.
    pub(crate) fn left_behind(name: &str) -> Option<Self> {
        // The name of a directory has one component. Another text must not lead to other files.
        let mut components = Path::new(name).components();
        let is_name = matches!(components.next(), Some(Component::Normal(_)));
        let files = Self::of(image::store_of_user().ok()?, name);
        (is_name && components.next().is_none() && files.directory().is_dir()).then_some(files)
    }

    /// Returns the name of the VM.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Returns the image store that contains the files.
    pub(crate) fn store(&self) -> &ImageStore {
        &self.store
    }

    /// Returns the directory for the files of all VMs.
    pub(super) fn parent(&self) -> PathBuf {
        self.store.vm_directory()
    }

    /// Creates the directory for the files of all VMs, for overlays without a name.
    pub(super) fn create_parent() -> Result<(), Failure> {
        let parent = image::store_of_user()?.vm_directory();
        create_directory(&parent).map_err(|error| not_usable(&parent, &error))
    }

    /// Returns the directory of this VM.
    fn directory(&self) -> PathBuf {
        self.parent().join(&self.name)
    }

    /// Returns the path of the initramfs.
    pub(super) fn initramfs(&self) -> PathBuf {
        self.directory().join(INITRAMFS)
    }

    /// Returns the path of the overlay.
    pub(super) fn overlay(&self) -> PathBuf {
        self.directory().join(OVERLAY)
    }

    /// Creates the directory, with the initramfs if there is one. The caller has reserved the
    /// name of the VM.
    ///
    /// The directory of an earlier VM can remain, for example if a command was killed. It is
    /// replaced, unless it contains data or the record of a VM in another runtime directory.
    pub(super) fn write(&self, initramfs: Option<&[u8]>) -> Result<(), Failure> {
        let directory = self.directory();
        if self.overlay().exists() || directory.join(RECORD).exists() {
            let name = &self.name;
            return Err(Failure {
                code: ErrorCode::NameTaken,
                detail: format!(
                    "{} contains the data of an earlier VM `{name}`",
                    directory.display()
                ),
                fix: Some(format!(
                    "choose another `--name`, or delete the data with `kiln rm {name}`"
                )),
            });
        }
        let write = || {
            remove_if_present(&directory)?;
            create_directory(&directory)?;
            initramfs.map_or(Ok(()), |content| write_private(&self.initramfs(), content))
        };
        write().map_err(|error| {
            self.remove_after_failure();
            not_usable(&directory, &error)
        })
    }

    /// Removes the files of a VM that could not be created. A failure is only a warning, because
    /// the user must learn why the VM does not exist.
    pub(super) fn remove_after_failure(&self) {
        if let Err(failure) = self.remove() {
            log::warn!("{}", failure.detail);
        }
    }

    /// Returns whether a running VM uses the overlay. It can have another runtime directory.
    pub(crate) fn is_locked(&self) -> bool {
        let overlay = File::open(self.overlay());
        overlay.is_ok_and(|overlay| matches!(overlay.try_lock(), Err(TryLockError::WouldBlock)))
    }

    /// Removes the files, but not a record. If a child of a fork has used the files after the
    /// removal of the VM, another VM can have the name now.
    pub(crate) fn remove(&self) -> Result<(), Failure> {
        let directory = self.directory();
        let removed = if directory.join(RECORD).exists() {
            remove_all_but_record(&directory)
        } else {
            remove_if_present(&directory)
        };
        removed.map_err(|error| not_usable(&directory, &error))
    }
}

/// Creates a directory to which only the current user has access, and its parents.
fn create_directory(directory: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
}

/// Writes a new file that only the current user can read. The environment of a program often
/// contains secrets. No incomplete file remains after a failure.
pub(super) fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(content)
        .inspect_err(|_| remove_incomplete(path))
}

/// Removes a file that could not be written completely.
fn remove_incomplete(file: &Path) {
    if let Err(error) = fs::remove_file(file) {
        log::warn!("cannot remove {}: {error}", file.display());
    }
}

/// Removes a directory with its files, if it exists.
fn remove_if_present(directory: &Path) -> io::Result<()> {
    match fs::remove_dir_all(directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Removes the files in a directory except for the record of a VM.
fn remove_all_but_record(directory: &Path) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_name() != RECORD {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Returns the failure for a directory that cannot be read or written.
fn not_usable(directory: &Path, error: &io::Error) -> Failure {
    Failure {
        code: ErrorCode::ImageStoreNotUsable,
        detail: format!("cannot use {}: {error}", directory.display()),
        fix: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_is_never_replaced() {
        let store = std::env::temp_dir().join(format!("kiln-vm-files-{}", std::process::id()));
        let files = VmFiles::of(ImageStore::new(store.clone()), "db");
        files.write(Some(b"one")).unwrap();
        // Without an overlay, the files are only the rest of an interrupted command.
        files.write(Some(b"two")).unwrap();
        assert_eq!(fs::read(files.initramfs()).unwrap(), b"two");
        fs::write(files.overlay(), "rows").unwrap();
        assert_eq!(
            files.write(Some(b"three")).unwrap_err().code,
            ErrorCode::NameTaken
        );
        assert_eq!(fs::read(files.initramfs()).unwrap(), b"two");

        // The record is that of a VM without such files, which stays.
        let record = files.directory().join(RECORD);
        fs::write(&record, "{}").unwrap();
        files.remove().unwrap();
        assert!(!files.overlay().exists());
        assert_eq!(
            files.write(Some(b"three")).unwrap_err().code,
            ErrorCode::NameTaken
        );
        fs::remove_file(record).unwrap();
        files.remove().unwrap();
        files.remove().unwrap();
        assert!(!files.directory().exists());
        fs::remove_dir_all(store).unwrap();
    }

    #[test]
    fn a_child_needs_the_files_of_its_parent() {
        let store = ImageStore::new("/store".into());
        let parent = VmFiles::of(store.clone(), "web");
        let mut spec = VmSpec::default();
        assert_eq!(VmFiles::needed_by(&spec, &store), []);
        spec.boot.initramfs = Some(parent.initramfs());
        let mut disk = kiln_spec::DiskSpec::new("/image");
        disk.overlay = Some(VmFiles::of(store.clone(), "web-1").overlay());
        disk.layers = vec![parent.overlay(), "/other/root.overlay".into()];
        spec.disks.push(disk);
        let needed = VmFiles::needed_by(&spec, &store);
        let names: Vec<_> = needed.iter().map(|files| &*files.name).collect();
        assert_eq!(names, ["web", "web-1"]);
        assert_eq!(needed[0], parent);
        let other = ImageStore::new("/other".into());
        assert_eq!(VmFiles::needed_by(&spec, &other), []);
    }

    #[test]
    fn a_path_is_not_a_name() {
        for name in ["", ".", "..", "/", "a/b", "../images"] {
            assert!(VmFiles::left_behind(name).is_none(), "{name}");
        }
    }
}
