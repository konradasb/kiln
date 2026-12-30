//! The VMs that use the disks of images.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use kiln_spec::VmSpec;

use crate::background::BackgroundVm;
use crate::failure::Failure;

/// The disks of all VMs of the current user, including stopped ones.
#[derive(Debug)]
pub(super) struct DiskUsers(Vec<DiskUser>);

/// A file that a VM uses.
#[derive(Debug)]
struct DiskUser {
    /// The name of the VM.
    vm: String,
    /// The path of the file.
    path: PathBuf,
}

impl DiskUsers {
    /// Reads the recorded specs of all VMs, which include devices that were added later.
    pub(super) fn find() -> Result<Self, Failure> {
        BackgroundVm::check_that_none_is_lost()?;
        let mut users = Vec::new();
        for background in BackgroundVm::all()? {
            let vm = match background.directory().read_vm() {
                Ok(vm) => vm,
                // The VM was removed in the meantime.
                Err(_) if !background.exists() => continue,
                Err(failure) => return Err(failure),
            };
            users.extend(files(&vm.spec).map(|path| DiskUser {
                vm: vm.name.clone(),
                path: path.clone(),
            }));
        }
        Ok(Self(users))
    }

    /// Returns who uses a file.
    pub(super) fn of(&self, path: &Path) -> Option<String> {
        let user = self.0.iter().find(|user| is_same_file(&user.path, path))?;
        Some(format!("the VM `{}`", user.vm))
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
