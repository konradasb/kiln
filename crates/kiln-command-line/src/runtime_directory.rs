//! The runtime directory of a user, with one subdirectory for each VM.
//!
//! This directory is the only shared state between VMs. Kiln has no daemon that could fail.
//! `docs/INTERFACE.md` lists the files.
//!
//! The directory is in memory. Each background VM also has a record on the disk, from which its
//! subdirectory is created again after a restart of the host (decision 0221).

mod vm_directory;

use std::path::{Path, PathBuf};
use std::{env, fs, io};

use kiln_error_codes::ErrorCode;
use kiln_image_store::ImageStore;
use kiln_spec::VmSpec;

use crate::failure::Failure;

pub(crate) use vm_directory::{
    ChangeLock, Claim, Lock, MigrationLock, Overlays, RECORDS, UnfinishedFork, UnfinishedMerge,
    VmDirectory,
};

/// The directory of all VMs of the current user.
#[derive(Debug)]
pub(crate) struct RuntimeDirectory {
    /// The path. The directory may not exist yet.
    path: PathBuf,
    /// The image store with the records of the VMs on the disk. `None` if the user has none.
    store: Option<ImageStore>,
}

/// A VM that has a record on the disk, but whose directory cannot be created again.
#[derive(Debug)]
pub(crate) struct LostVm {
    /// The name.
    pub(crate) name: String,
    /// The reason.
    pub(crate) failure: Failure,
}

impl RuntimeDirectory {
    /// Returns the runtime directory of the current user.
    pub(crate) fn of_user() -> Self {
        let user = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        // The XDG specification requires that a relative path is ignored.
        let user = user.filter(|path| path.is_absolute());
        Self {
            path: user.unwrap_or_else(default_directory).join("kiln"),
            store: store_of_user(),
        }
    }

    /// Returns the runtime directory at this path, without an image store.
    #[cfg(test)]
    pub(crate) fn at(path: PathBuf) -> Self {
        Self { path, store: None }
    }

    /// Returns the same runtime directory with the VMs of another image store. New VMs belong to
    /// this store.
    pub(crate) fn with_store(self, store: Option<ImageStore>) -> Self {
        Self { store, ..self }
    }

    /// Returns the directory of the VM with this name, whether or not it exists.
    pub(crate) fn vm(&self, name: &str) -> VmDirectory {
        let path = self.path.join(name);
        VmDirectory::new(path, name.to_owned(), self.store.clone())
    }

    /// Returns the directories of all existing VMs, sorted by name.
    pub(crate) fn vms(&self) -> Result<Vec<VmDirectory>, Failure> {
        self.directories_with(VmDirectory::has_vm)
    }

    /// Returns the directories of all processes that wait for a VM, sorted by name.
    pub(crate) fn waiting(&self) -> Result<Vec<VmDirectory>, Failure> {
        self.directories_with(VmDirectory::is_waiting)
    }

    /// Returns the directories of all existing and expected VMs, sorted by name.
    pub(crate) fn existing_and_expected(&self) -> Result<Vec<VmDirectory>, Failure> {
        self.directories_with(VmDirectory::is_existing_or_expected)
    }

    /// Returns the directories that satisfy a condition, sorted by name.
    fn directories_with(
        &self,
        condition: impl Fn(&VmDirectory) -> bool,
    ) -> Result<Vec<VmDirectory>, Failure> {
        let mut directories = self.directories()?;
        directories.retain(condition);
        directories.sort_by(|one, other| one.name().cmp(other.name()));
        Ok(directories)
    }

    /// Removes the directories of processes that were killed before they recorded their VM.
    pub(crate) fn remove_abandoned(&self) -> Result<(), Failure> {
        let mut directories = self.directories()?.into_iter();
        directories.try_for_each(|directory| directory.remove_if_abandoned())
    }

    /// Returns all directories, including those without a VM.
    fn directories(&self) -> Result<Vec<VmDirectory>, Failure> {
        match self.restore_all() {
            Ok(lost) => lost
                .iter()
                .for_each(|lost| log::debug!("`{}`: {}", lost.name, lost.failure.detail)),
            // The VMs with a directory do not need their records.
            Err(failure) => log::warn!("{}", failure.detail),
        }
        let names = names_in(&self.path)?;
        let directories: Vec<_> = names.iter().map(|name| self.vm(name)).collect();
        for directory in &directories {
            if let Err(failure) = directory.complete_unfinished_child() {
                log::warn!("`{}`: {}", directory.name(), failure.detail);
            }
        }
        Ok(directories)
    }

    /// Creates the directories again that a restart of the host has removed. Returns the VMs for
    /// which this is not possible.
    pub(crate) fn restore_all(&self) -> Result<Vec<LostVm>, Failure> {
        let Some(store) = &self.store else {
            return Ok(Vec::new());
        };
        let names = names_in(&store.vm_directory())?.into_iter();
        let lost = names.filter_map(|name| {
            let failure = self.vm(&name).restore().err()?;
            Some(LostVm { name, failure })
        });
        Ok(lost.collect())
    }

    /// Returns the specs of the recorded VMs on other hosts or in other runtime directories.
    pub(crate) fn specs_elsewhere(&self) -> Result<Vec<VmSpec>, Failure> {
        let Some(store) = &self.store else {
            return Ok(Vec::new());
        };
        let names = names_in(&store.vm_directory())?.into_iter();
        let specs = names.flat_map(|name| self.vm(&name).specs_elsewhere().collect::<Vec<_>>());
        Ok(specs.collect())
    }

    /// Returns the directory of the existing or expected VM with this name, or with this unique
    /// prefix of its name.
    pub(crate) fn find(&self, name: &str) -> Result<VmDirectory, Failure> {
        // A command can have a thousand names, and must not read all directories for each of them.
        // An invalid name could be a path to another directory.
        let exact = kiln_spec::check_name(name).map(|()| self.vm(name));
        if let Ok(vm) = exact {
            vm.restore()?;
            if vm.is_existing_or_expected() {
                return Ok(vm);
            }
        }
        let mut vms = self.existing_and_expected()?;
        vms.retain(|vm| vm.name().starts_with(name) && !name.is_empty());
        let names: Vec<_> = vms.iter().map(VmDirectory::name).collect();
        let names = names.join("`, `");
        match (vms.pop(), vms.is_empty()) {
            (Some(vm), true) => Ok(vm),
            (Some(_), false) => Err(Failure {
                code: ErrorCode::AmbiguousName,
                detail: format!("`{name}` is ambiguous: it matches `{names}`"),
                fix: Some("use a longer prefix".to_owned()),
            }),
            (None, _) => Err(Failure {
                code: ErrorCode::VmNotFound,
                detail: format!("VM `{name}` does not exist"),
                fix: Some("list the existing VMs with `kiln ps`".to_owned()),
            }),
        }
    }
}

/// Returns the image store that the environment of this process selects. It contains the records of
/// new VMs, and the files of those from container images.
fn store_of_user() -> Option<ImageStore> {
    ImageStore::of_user().ok()
}

/// Returns the directory for the files of running programs if the environment has none.
#[cfg(target_os = "linux")]
fn default_directory() -> PathBuf {
    "/run".into()
}

/// Returns the directory for the files of running programs if the environment has none. macOS has
/// no such directory. It deletes files in the directory for temporary files after three days, which
/// a VM can outlive.
#[cfg(target_os = "macos")]
fn default_directory() -> PathBuf {
    let home = env::home_dir().unwrap_or_else(env::temp_dir);
    home.join(".local/state")
}

/// Returns the names of the subdirectories of a directory, or none if it does not exist.
fn names_in(directory: &Path) -> Result<Vec<String>, Failure> {
    let failed = |error| not_usable(directory, &error);
    let entries = match fs::read_dir(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.map_err(failed)?,
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        let is_directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
        // Kiln creates only names in UTF-8.
        if let Ok(name) = entry.file_name().into_string()
            && is_directory
        {
            names.push(name);
        }
    }
    Ok(names)
}

/// Returns the failure for a directory or a file in it.
fn not_usable(path: &Path, error: &io::Error) -> Failure {
    Failure {
        code: ErrorCode::RuntimeDirectoryNotUsable,
        detail: format!("cannot use {}: {error}", path.display()),
        fix: None,
    }
}

#[cfg(test)]
mod tests;
