//! The runtime directory of a user, with one subdirectory for each VM.
//!
//! This directory is the only shared state between VMs. Kiln has no daemon that could fail.
//! `docs/INTERFACE.md` lists the files.

mod vm_directory;

use std::path::{Path, PathBuf};
use std::{env, fs, io};

use kiln_error_codes::ErrorCode;

use crate::failure::Failure;

pub(crate) use vm_directory::{Claim, Lock, VmDirectory};

/// The directory of all VMs of the current user.
#[derive(Debug)]
pub(crate) struct RuntimeDirectory {
    /// The path. The directory may not exist yet.
    path: PathBuf,
}

impl RuntimeDirectory {
    /// Returns the runtime directory of the current user.
    pub(crate) fn of_user() -> Self {
        let user = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        // The XDG specification requires that a relative path is ignored.
        let user = user.filter(|path| path.is_absolute());
        Self {
            path: user.unwrap_or_else(|| "/run".into()).join("kiln"),
        }
    }

    /// Returns the directory of the VM with this name, whether or not it exists.
    pub(crate) fn vm(&self, name: &str) -> VmDirectory {
        VmDirectory::new(self.path.join(name), name.to_owned())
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
        let entries = match fs::read_dir(&self.path) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(not_usable(&self.path, &error)),
        };
        let mut directories = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| not_usable(&self.path, &error))?;
            let is_directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
            // Kiln creates only names in UTF-8.
            if let Ok(name) = entry.file_name().into_string()
                && is_directory
            {
                directories.push(self.vm(&name));
            }
        }
        Ok(directories)
    }

    /// Returns the directory of the existing or expected VM with this name, or with this unique
    /// prefix of its name.
    pub(crate) fn find(&self, name: &str) -> Result<VmDirectory, Failure> {
        // A command can have a thousand names, and must not read all directories for each of them. An
        // invalid name could be a path to another directory.
        let exact = kiln_spec::check_name(name).map(|()| self.vm(name));
        if let Ok(vm) = exact
            && vm.is_existing_or_expected()
        {
            return Ok(vm);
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
