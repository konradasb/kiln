//! The files of a VM from a container image: its initramfs, and the overlay of its root disk.
//!
//! They are next to the images, and not in the runtime directory, which is in memory. A VM can
//! therefore be stopped and started again without a loss of data. `kiln rm` removes them. The
//! directory of a VM also contains its record, from which it is listed after a restart of the host.

use std::fs::{self, DirBuilder, DirEntry, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use kiln_error_codes::ErrorCode;
use kiln_image_store::ImageStore;
use kiln_spec::{DiskSpec, VmSpec};
use rustix::io::{FdFlags, fcntl_setfd};

use super::ROOT_DISK;
use crate::background::check_unneeded;
use crate::failure::Failure;
use crate::image;
use crate::runtime_directory::RECORDS;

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

    /// Returns whether a VM with this spec, on any host, needs these files. Another host can have
    /// the store at another path, so only the end of each path is compared.
    pub(crate) fn are_named_in(&self, spec: &VmSpec) -> bool {
        let parent = self.parent();
        let Some(end) = parent.file_name() else {
            return false;
        };
        let end = Path::new(end).join(&self.name);
        let disks = spec.disks.iter();
        let overlays = disks.flat_map(|disk| disk.overlay.iter().chain(&disk.layers));
        let mut paths = spec.boot.initramfs.iter().chain(overlays);
        paths.any(|path| path.parent().is_some_and(|parent| parent.ends_with(&end)))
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

    /// Checks that this host has the initramfs of a VM that arrives from another host, if Kiln has
    /// created it. The source removes its copy after the migration, and the VM could never start
    /// again. A missing file of the user is no error, because the user still has the original.
    pub(crate) fn check_arrived(spec: &VmSpec) -> Result<(), Failure> {
        let store = Self::original_store(spec);
        let Some(path) = store.and_then(|store| Self::initramfs_in(spec, &store)) else {
            return Ok(());
        };
        // The source reports only the detail.
        File::open(path).map(drop).map_err(|error| Failure {
            code: ErrorCode::ImageStoreNotUsable,
            detail: format!(
                "the VM could not start again, because the destination cannot open its initramfs \
                 {}: {error}. Copy this file to the destination first, and pass \
                 `--set=boot.initramfs=PATH` if its path differs there. If the source lacks the \
                 file too, the VM cannot start again on any host: pass the path of any other file \
                 to migrate it nevertheless",
                path.display()
            ),
            fix: None,
        })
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

    /// Returns the paths of all overlays in the directory. A fork creates further ones, with a
    /// number as an additional suffix.
    fn overlays(&self) -> io::Result<Vec<PathBuf>> {
        let entries = match fs::read_dir(self.directory()) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let is_overlay = |entry: &DirEntry| {
            let name = entry.file_name();
            name.to_str().is_some_and(|name| name.starts_with(OVERLAY))
        };
        let overlays = entries.filter(|entry| entry.as_ref().map_or(true, is_overlay));
        overlays.map(|entry| Ok(entry?.path())).collect()
    }

    /// Creates the directory, with the initramfs if there is one. The caller has reserved the
    /// name of the VM.
    ///
    /// The directory of an earlier VM can remain, for example if a command was killed. It is
    /// replaced, unless it contains data, the record of a VM in another runtime directory, or the
    /// initramfs of a child of a fork or of a running VM.
    pub(super) fn write(&self, initramfs: Option<&[u8]>) -> Result<(), Failure> {
        let directory = self.directory();
        if directory.exists() {
            check_unneeded(self)?;
        }
        if self.is_locked() {
            return Err(Failure {
                code: ErrorCode::NameTaken,
                detail: format!(
                    "a VM on another host or in another runtime directory uses {}",
                    directory.display()
                ),
                fix: Some("choose another `--name`".to_owned()),
            });
        }
        let overlays = self.overlays();
        let overlays = overlays.map_err(|error| not_usable(&directory, &error))?;
        if !overlays.is_empty() || has_records(&directory) {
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

    /// Locks the initramfs for the next process that this process starts.
    ///
    /// A VM in the foreground has no record in the store, and its overlay has no name. Without the
    /// lock, a command with another runtime directory could remove or replace the initramfs, which
    /// a snapshot needs. Returns `None` if the file system has no locks.
    pub(super) fn lock_for_child_process(&self) -> Option<File> {
        let path = self.initramfs();
        let lock = || {
            let file = File::options().read(true).write(true).open(&path)?;
            file.try_lock()?;
            fcntl_setfd(&file, FdFlags::empty())?;
            io::Result::Ok(file)
        };
        lock()
            .inspect_err(|error| log::debug!("cannot lock {}: {error}", path.display()))
            .ok()
    }

    /// Returns whether a running VM uses the initramfs or one of the overlays. It can have another
    /// runtime directory, or be on another host.
    pub(crate) fn is_locked(&self) -> bool {
        is_locked(&self.initramfs())
            || self
                .overlays()
                .is_ok_and(|overlays| overlays.iter().any(|overlay| is_locked(overlay)))
    }

    /// Removes the files, but not a record. If a child of a fork has used the files after the
    /// removal of the VM, another VM can have the name now.
    pub(crate) fn remove(&self) -> Result<(), Failure> {
        let directory = self.directory();
        let removed = if has_records(&directory) {
            remove_all_but_records(&directory)
        } else {
            remove_if_present(&directory)
        };
        removed.map_err(|error| not_usable(&directory, &error))
    }
}

/// Returns whether a VM uses a file. A file whose lock cannot be checked counts as used.
fn is_locked(file: &Path) -> bool {
    // NFS refuses an exclusive lock through a file that is open only for reading.
    let file = match File::options().read(true).write(true).open(file) {
        Err(error) if error.kind() == ErrorKind::NotFound => return false,
        Err(_) => return true,
        Ok(file) => file,
    };
    file.try_lock().is_err()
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

/// Returns whether a directory contains a record of a VM. A record that cannot be checked counts,
/// because the caller deletes the directory otherwise.
fn has_records(directory: &Path) -> bool {
    let mut records = RECORDS.iter();
    records.any(|record| !matches!(directory.join(record).try_exists(), Ok(false)))
}

/// Removes the files in a directory except for the records of VMs.
fn remove_all_but_records(directory: &Path) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if RECORDS.iter().all(|record| entry.file_name() != **record) {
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
    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn data_is_never_replaced() {
        let store = TestDirectory::new("vm-files");
        let files = VmFiles::of(ImageStore::new(store.to_path_buf()), "db");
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
        let record = files.directory().join(RECORDS[0]);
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

        // After a fork and a merge of the layers, only the new overlay remains.
        files.write(None).unwrap();
        fs::write(files.directory().join("root.overlay.2"), "rows").unwrap();
        assert_eq!(files.write(None).unwrap_err().code, ErrorCode::NameTaken);
    }

    #[test]
    fn a_record_that_cannot_be_checked_is_kept() {
        let store = TestDirectory::new("unreadable-record");
        let files = VmFiles::of(ImageStore::new(store.to_path_buf()), "db");
        files.write(None).unwrap();
        // The resolution of a link to itself fails, like the access to a lost network share.
        let record = files.directory().join(RECORDS[0]);
        std::os::unix::fs::symlink(&record, &record).unwrap();
        assert_eq!(files.write(None).unwrap_err().code, ErrorCode::NameTaken);
        files.remove().unwrap();
        assert!(fs::symlink_metadata(&record).is_ok());
    }

    #[test]
    fn a_lock_on_any_overlay_counts() {
        let store = TestDirectory::new("locked-vm-files");
        let files = VmFiles::of(ImageStore::new(store.to_path_buf()), "db");
        assert!(!files.is_locked());
        files.write(None).unwrap();
        fs::write(files.overlay(), "").unwrap();
        let second = files.directory().join("root.overlay.1");
        let locked = File::create(&second).unwrap();
        assert!(!files.is_locked());
        locked.lock().unwrap();
        assert!(files.is_locked());
        drop(locked);
        assert!(!files.is_locked());
        // The lock of a directory cannot be checked.
        fs::remove_file(&second).unwrap();
        fs::create_dir(&second).unwrap();
        assert!(files.is_locked());
    }

    #[test]
    fn a_locked_initramfs_is_not_replaced() {
        let store = TestDirectory::new("locked-initramfs");
        let files = VmFiles::of(ImageStore::new(store.to_path_buf()), "web");
        files.write(Some(b"one")).unwrap();
        let lock = files.lock_for_child_process().unwrap();
        assert!(files.is_locked());
        assert_eq!(
            files.write(Some(b"two")).unwrap_err().code,
            ErrorCode::NameTaken
        );
        assert_eq!(fs::read(files.initramfs()).unwrap(), b"one");
        drop(lock);
        files.write(Some(b"two")).unwrap();
        assert_eq!(fs::read(files.initramfs()).unwrap(), b"two");
    }

    #[test]
    fn a_vm_on_another_host_can_need_the_files() {
        let files = VmFiles::of(ImageStore::new("/store".into()), "web");
        let mut spec = VmSpec::default();
        assert!(!files.are_named_in(&spec));
        for (path, is_needed) in [
            ("/mnt/store/vms/web/root.overlay.1", true),
            ("/mnt/store/vms/web-1/root.overlay", false),
            ("/web/root.overlay", false),
        ] {
            let mut disk = DiskSpec::new("/image");
            disk.overlay = Some(path.into());
            spec.disks = vec![disk];
            assert_eq!(files.are_named_in(&spec), is_needed, "{path}");
        }
        spec.boot.initramfs = Some(files.initramfs());
        assert!(files.are_named_in(&spec));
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
    fn a_vm_arrives_with_its_initramfs() {
        let directory = TestDirectory::new("arrived");
        let store = ImageStore::new(directory.join("images"));
        let files = VmFiles::of(store.clone(), "web");
        let image = format!("sha256-{}-v1.ext4", "0".repeat(64));
        let mut root = DiskSpec::new(store.directory().join(image));
        root.id = Some(ROOT_DISK.to_owned());
        let mut spec = VmSpec::default();
        spec.boot.initramfs = Some(files.initramfs());
        spec.disks.push(root);
        let failure = VmFiles::check_arrived(&spec).unwrap_err();
        let path = files.initramfs();
        assert!(failure.detail.contains(path.to_str().unwrap()));
        files.write(Some(b"agent")).unwrap();
        VmFiles::check_arrived(&spec).unwrap();
        // The user still has a file of their own.
        spec.boot.initramfs = Some("/missing/initramfs".into());
        VmFiles::check_arrived(&spec).unwrap();
    }

    #[test]
    fn a_path_is_not_a_name() {
        for name in ["", ".", "..", "/", "a/b", "../images"] {
            assert!(VmFiles::left_behind(name).is_none(), "{name}");
        }
    }
}
