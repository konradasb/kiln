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
use kiln_spec::VmSpec;

use crate::failure::Failure;
use crate::image;
use crate::runtime_directory::RECORD;

/// The initramfs.
const INITRAMFS: &str = "initramfs.cpio";

/// The overlay of the root disk.
const OVERLAY: &str = "root.overlay";

/// The files of a VM.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct VmData {
    /// The directory of the files of all VMs.
    parent: PathBuf,
    /// The name of the VM, which is that of its directory.
    name: String,
}

impl VmData {
    /// Returns the files of the VM with this name.
    pub(crate) fn of(name: &str) -> Result<Self, Failure> {
        let store = ImageStore::of_user().map_err(|error| image::failure(&error))?;
        Ok(Self {
            parent: store.vm_directory(),
            name: name.to_owned(),
        })
    }

    /// Returns the files that a VM with this spec needs. After a fork, they include those of its
    /// parent, whose overlay is a layer of the disks of both VMs.
    pub(crate) fn needed_by(spec: &VmSpec) -> Vec<Self> {
        let Ok(Self { parent, .. }) = Self::of("") else {
            return Vec::new();
        };
        let disks = spec.disks.iter();
        let overlays = disks.flat_map(|disk| disk.overlay.iter().chain(&disk.layers));
        let mut all = Vec::new();
        for path in spec.boot.initramfs.iter().chain(overlays) {
            let Ok(inner) = path.strip_prefix(&parent) else {
                continue;
            };
            if let Some(Component::Normal(name)) = inner.components().next() {
                let data = Self {
                    parent: parent.clone(),
                    name: name.to_string_lossy().into_owned(),
                };
                if !all.contains(&data) {
                    all.push(data);
                }
            }
        }
        all
    }

    /// Returns the IDs of the disks in a spec whose overlay Kiln has created. After a fork, the
    /// overlay has another file name.
    pub(crate) fn disks_in(spec: &VmSpec) -> Vec<String> {
        let Ok(Self { parent, .. }) = Self::of("") else {
            return Vec::new();
        };
        let is_own = |overlay: &PathBuf| overlay.starts_with(&parent);
        let disks = spec.disks.iter();
        let disks = disks.filter(|disk| disk.overlay.as_ref().is_some_and(is_own));
        disks.filter_map(|disk| disk.id.clone()).collect()
    }

    /// Returns the path of the initramfs in a spec if Kiln has created it.
    pub(super) fn initramfs_in(spec: &VmSpec) -> Option<&Path> {
        let path = spec.boot.initramfs.as_deref()?;
        let name = path.parent()?.file_name()?.to_str()?;
        let data = Self::of(name).ok()?;
        (data.initramfs() == path).then_some(path)
    }

    /// Returns the files in the directory of the VM with this name, if there is one.
    pub(crate) fn left_behind(name: &str) -> Option<Self> {
        // The name of a directory has one component. Another text must not lead to other files.
        let mut components = Path::new(name).components();
        let is_name = matches!(components.next(), Some(Component::Normal(_)));
        let data = Self::of(name).ok()?;
        (is_name && components.next().is_none() && data.directory().is_dir()).then_some(data)
    }

    /// Returns the name of the VM.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Returns the directory for the files of all VMs.
    pub(super) fn parent(&self) -> PathBuf {
        self.parent.clone()
    }

    /// Creates the directory for the files of all VMs, for overlays without a name.
    pub(super) fn create_parent() -> Result<(), Failure> {
        let parent = Self::of("")?.parent;
        create_directory(&parent).map_err(|error| not_usable(&parent, &error))
    }

    /// Returns the directory of this VM.
    fn directory(&self) -> PathBuf {
        self.parent.join(&self.name)
    }

    /// Returns the path of the initramfs.
    pub(super) fn initramfs(&self) -> PathBuf {
        self.directory().join(INITRAMFS)
    }

    /// Returns the path of the overlay.
    pub(super) fn overlay(&self) -> PathBuf {
        self.directory().join(OVERLAY)
    }

    /// Creates the directory, with the initramfs if there is one. The caller has reserved the name of the VM.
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
        write().map_err(|error| not_usable(&directory, &error))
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
/// contains secrets.
pub(super) fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(content)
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
        let parent = std::env::temp_dir().join(format!("kiln-vm-data-{}", std::process::id()));
        let data = VmData {
            parent: parent.clone(),
            name: "db".to_owned(),
        };
        data.write(Some(b"one")).unwrap();
        // Without an overlay, the files are only the rest of an interrupted command.
        data.write(Some(b"two")).unwrap();
        assert_eq!(fs::read(data.initramfs()).unwrap(), b"two");
        fs::write(data.overlay(), "rows").unwrap();
        assert_eq!(
            data.write(Some(b"three")).unwrap_err().code,
            ErrorCode::NameTaken
        );
        assert_eq!(fs::read(data.initramfs()).unwrap(), b"two");

        // The record is that of a VM without such files, which stays.
        let record = data.directory().join(RECORD);
        fs::write(&record, "{}").unwrap();
        data.remove().unwrap();
        assert!(!data.overlay().exists());
        assert_eq!(
            data.write(Some(b"three")).unwrap_err().code,
            ErrorCode::NameTaken
        );
        fs::remove_file(record).unwrap();
        data.remove().unwrap();
        data.remove().unwrap();
        assert!(!data.directory().exists());
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn a_child_needs_the_files_of_its_parent() {
        let parent = VmData::of("web").unwrap();
        let mut spec = VmSpec::default();
        assert_eq!(VmData::needed_by(&spec), []);
        spec.boot.initramfs = Some(parent.initramfs());
        let mut disk = kiln_spec::DiskSpec::new("/image");
        disk.overlay = Some(VmData::of("web-1").unwrap().overlay());
        disk.layers = vec![parent.overlay(), "/other/root.overlay".into()];
        spec.disks.push(disk);
        let needed = VmData::needed_by(&spec);
        let names: Vec<_> = needed.iter().map(|data| &*data.name).collect();
        assert_eq!(names, ["web", "web-1"]);
        assert_eq!(needed[0], parent);
    }

    #[test]
    fn a_path_is_not_a_name() {
        for name in ["", ".", "..", "/", "a/b", "../images"] {
            assert!(VmData::left_behind(name).is_none(), "{name}");
        }
    }
}
