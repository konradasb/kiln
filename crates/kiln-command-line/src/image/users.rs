//! The VMs that use the disks of images.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use kiln_image_store::ImageStore;
use kiln_spec::VmSpec;

use crate::background::BackgroundVm;
use crate::failure::Failure;
use crate::runtime_directory::RuntimeDirectory;

/// The disks of all known VMs, including stopped ones.
#[derive(Debug)]
pub(super) struct DiskUsers {
    /// The files of the VMs in the runtime directory of the current user.
    here: Vec<DiskUser>,
    /// The files of the recorded VMs on other hosts or in other runtime directories.
    elsewhere: Vec<PathBuf>,
}

/// A file that a VM uses.
#[derive(Debug)]
struct DiskUser {
    /// The name of the VM.
    vm: String,
    /// The path of the file.
    path: PathBuf,
}

impl DiskUsers {
    /// Reads the recorded specs of all VMs, which include devices that were added later. The store
    /// contains the records of the VMs elsewhere.
    pub(super) fn find(store: &ImageStore) -> Result<Self, Failure> {
        BackgroundVm::check_that_none_is_lost()?;
        let runtime_directory = RuntimeDirectory::of_user().with_store(Some(store.clone()));
        let elsewhere = runtime_directory.specs_elsewhere()?;
        let elsewhere = elsewhere.iter().flat_map(files).cloned().collect();
        let mut here = Vec::new();
        for background in BackgroundVm::all()? {
            let vm = match background.directory().read_vm() {
                Ok(vm) => vm,
                // The VM was removed in the meantime.
                Err(_) if !background.exists() => continue,
                Err(failure) => return Err(failure),
            };
            here.extend(files(&vm.spec).map(|path| DiskUser {
                vm: vm.name.clone(),
                path: path.clone(),
            }));
        }
        Ok(Self { here, elsewhere })
    }

    /// Returns who uses the disk of an image.
    pub(super) fn of(&self, disk: &Path) -> Option<String> {
        if let Some(user) = self.here.iter().find(|user| is_same_file(&user.path, disk)) {
            return Some(format!("the VM `{}`", user.vm));
        }
        // Another host can have the store at another path. The name of the disk contains the digest
        // of the image.
        let mut elsewhere = self.elsewhere.iter();
        let is_used = elsewhere.any(|path| path.file_name() == disk.file_name());
        is_used.then(|| "a VM on another host or in another runtime directory".to_owned())
    }
}

/// Returns the images that a VM needs.
fn files(spec: &VmSpec) -> impl Iterator<Item = &PathBuf> {
    let disks = spec.disks.iter().flat_map(|disk| {
        let others = disk.layers.iter().chain(&disk.referenced_files);
        [&disk.path].into_iter().chain(others)
    });
    disks.chain(spec.pmem.iter().map(|device| &device.path))
}

/// Returns whether two paths lead to the same file, possibly through a link.
fn is_same_file(one: &Path, other: &Path) -> bool {
    let identity = |path| {
        let metadata = fs::metadata(path).ok()?;
        Some((metadata.dev(), metadata.ino()))
    };
    one == other || identity(one).is_some_and(|one| Some(one) == identity(other))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_vm_on_another_host_uses_a_disk_at_another_path() {
        let users = DiskUsers {
            here: vec![DiskUser {
                vm: "web".to_owned(),
                path: "/images/sha256-1-v1.ext4".into(),
            }],
            elsewhere: vec!["/nfs/images/sha256-2-v1.ext4".into()],
        };
        let user = |disk: &str| users.of(Path::new(disk));
        assert_eq!(
            user("/images/sha256-1-v1.ext4").as_deref(),
            Some("the VM `web`")
        );
        assert!(user("/images/sha256-2-v1.ext4").is_some());
        assert_eq!(user("/images/sha256-3-v1.ext4"), None);
    }

    #[test]
    fn a_vm_needs_the_images_of_its_disks_and_pmem_devices() {
        let spec = json!({
            "disks": [
                { "path": "/a", "overlay": "/own", "layers": ["/b"] },
                { "path": "/c", "format": "qcow2", "referenced_files": ["/d"], "read_only": true },
            ],
            "pmem": [{ "path": "/e", "read_only": true }],
        });
        let spec = VmSpec::from_value(spec).unwrap();
        let files: Vec<_> = files(&spec).collect();
        assert_eq!(files, ["/a", "/b", "/c", "/d", "/e"].map(Path::new));
    }
}
