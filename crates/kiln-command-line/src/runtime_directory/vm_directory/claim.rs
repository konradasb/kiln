//! The reservation of a name, from the creation of the directory until the VM exists.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::path::Path;

use kiln_error_codes::ErrorCode;

use super::{LOCK, Lock, VmDirectory, is_at, not_usable};
use crate::failure::Failure;
use crate::runtime_directory::store_of_user;

/// The reserved directory of a new VM, or of a VM in this process. The directory is removed on
/// drop, unless it is kept.
#[derive(Debug)]
pub(crate) struct Claim {
    /// The directory.
    directory: VmDirectory,
    /// The lock.
    lock: Lock,
    /// Whether the directory remains after the drop.
    is_kept: bool,
}

impl VmDirectory {
    /// Creates the directory for a new VM, and reserves its name.
    pub(crate) fn claim(self) -> Result<Claim, Failure> {
        // A VM from before a restart of the host still has its name.
        self.restore()?;
        let taken = || Failure {
            code: ErrorCode::NameTaken,
            detail: format!("VM `{}` already exists", self.name),
            fix: Some(format!(
                "choose another `--name`, or remove it with `kiln rm {}`",
                self.name
            )),
        };
        let claim = self.reserve()?.ok_or_else(taken)?;
        self.remove_temporary_files()?;
        if let Some(store) = &self.selected_store {
            self.write_store(store)?;
        }
        Ok(claim)
    }

    /// Returns the directory of this API socket and its lock, if the standard input of this process
    /// is this lock.
    pub(crate) fn with_inherited_lock(api_socket: &Path) -> io::Result<Option<(Self, Lock)>> {
        let path = api_socket.parent().unwrap_or(Path::new(""));
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            return Ok(None);
        };
        let lock = File::from(io::stdin().as_fd().try_clone_to_owned()?);
        if !is_at(&lock, &path.join(LOCK))? {
            return Ok(None);
        }
        let directory = Self::new(path.to_owned(), name.to_owned(), store_of_user());
        Ok(Some((directory, Lock::inherited(lock))))
    }

    /// Reserves the name without a preparation of the directory. Returns `None` if the name belongs
    /// to a VM, or to a process that creates or awaits one.
    pub(crate) fn reserve(&self) -> Result<Option<Claim>, Failure> {
        let lock = self.make_and_lock();
        let lock = lock.map_err(|error| not_usable(&self.path, &error))?;
        let lock = lock.filter(|_| !self.has_vm());
        Ok(lock.map(|lock| Claim {
            directory: self.clone(),
            lock,
            is_kept: false,
        }))
    }
}

impl Claim {
    /// Returns the directory of this API socket, if `kiln serve --detach` has reserved it for this
    /// process. The standard input is then the lock.
    pub(crate) fn inherited(api_socket: &Path) -> io::Result<Option<Self>> {
        let inherited = VmDirectory::with_inherited_lock(api_socket)?;
        let inherited = inherited.filter(|(directory, _)| directory.is_waiting());
        Ok(inherited.map(|(directory, lock)| Self {
            directory,
            lock,
            is_kept: false,
        }))
    }

    /// Returns the directory.
    pub(crate) fn directory(&self) -> &VmDirectory {
        &self.directory
    }

    /// Returns the lock.
    pub(crate) fn lock(&self) -> &Lock {
        &self.lock
    }

    /// Keeps the directory, and releases the lock.
    pub(crate) fn keep(mut self) -> VmDirectory {
        self.is_kept = true;
        self.directory.clone()
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if self.is_kept {
            return;
        }
        if let Err(failure) = self.directory.remove(&self.lock) {
            log::warn!("{}", failure.detail);
        }
    }
}

#[cfg(test)]
mod tests {
    use kiln_test_files::TestDirectory;

    use super::*;
    use crate::runtime_directory::RuntimeDirectory;

    #[test]
    fn only_a_process_that_receives_the_lock_keeps_it() {
        let files = TestDirectory::new("claim");
        let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
        let reserve = || directory.reserve().unwrap();
        let mut claim = reserve().unwrap();
        claim.is_kept = true;
        // A new process has a copy of each open file until its program runs.
        let copy = claim.lock.file.try_clone().unwrap();
        drop(claim);
        let mut claim = reserve().unwrap();
        claim.is_kept = true;
        drop(copy);
        let received = claim.lock.to_file().unwrap();
        drop(claim);
        assert!(reserve().is_none());
        // The process with this standard input drops its claim before it ends.
        let inherited = Lock::inherited(File::from(received).try_clone().unwrap());
        let input = inherited.file.try_clone().unwrap();
        drop(inherited);
        assert!(reserve().is_none());
        drop(input);
        assert!(reserve().is_some());
    }
}
