//! The VMs that use the disks of images.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use kiln_spec::DiskSpec;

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
    /// Reads the specs of all VMs.
    ///
    /// A disk that was added to a running VM later is not in its recorded spec. Such a disk is
    /// locked, and the VM no longer needs it after it has stopped.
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
            let files = vm.spec.disks.iter().flat_map(files);
            users.extend(files.map(|path| DiskUser {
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

/// Returns the files that a disk needs and does not change.
fn files(disk: &DiskSpec) -> impl Iterator<Item = &PathBuf> {
    let others = disk.layers.iter().chain(&disk.referenced_files);
    [&disk.path].into_iter().chain(others)
}

/// Returns whether two paths lead to the same file, possibly through a link.
fn is_same_file(one: &Path, other: &Path) -> bool {
    let identity = |path| {
        let metadata = fs::metadata(path).ok()?;
        Some((metadata.dev(), metadata.ino()))
    };
    one == other || identity(one).is_some_and(|one| Some(one) == identity(other))
}
