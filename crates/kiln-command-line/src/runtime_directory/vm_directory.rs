//! The directory of a VM.
//!
//! A process must hold the lock of the directory to change it, and the VM process holds this lock
//! until it ends. The name, the disks and the networks of a VM can therefore not be reused while
//! its process is still ending.

mod host_identity;
mod process_identity;
mod restoration;
mod store_path;
mod vm_record;

use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use kiln_api::Vm;
use kiln_error_codes::ErrorCode;
use kiln_image_store::ImageStore;
use kiln_spec::UnknownFields;

use super::{not_usable, store_of_user};
use crate::control_thread::OwnPaths;
use crate::failure::Failure;
pub(crate) use vm_record::RECORD;

/// The time limit for the end of the VM process after the stop of the VM.
const PATIENCE: Duration = Duration::from_secs(10);

/// The interval between attempts to acquire the lock.
const INTERVAL: Duration = Duration::from_millis(1);

/// The minimum age of an abandoned directory. A process that creates a VM acquires the lock of the
/// new directory within this time.
const MINIMUM_AGE: Duration = Duration::from_secs(10);

/// The files in the directory. The lock is removed last.
const FILES: [&str; 8] = [
    VM,
    STORE,
    WAITING,
    API_SOCKET,
    VSOCK_SOCKET,
    "console.log",
    "kiln.log",
    LOCK,
];

/// The file with the description of the VM.
const VM: &str = "vm.json";

/// The file with the path of the image store that the VM belongs to.
const STORE: &str = "store";

/// An empty file that exists while the process waits for a VM.
const WAITING: &str = "waiting";

/// The Unix socket of the API.
const API_SOCKET: &str = "api.sock";

/// The Unix socket of the vsock device.
const VSOCK_SOCKET: &str = "vsock.sock";

/// The lock file.
const LOCK: &str = "lock";

/// The directory of a VM.
#[derive(Clone, Debug)]
pub(crate) struct VmDirectory {
    /// The path.
    path: PathBuf,
    /// The name of the VM.
    name: String,
    /// The image store that the environment selects. `None` if the user has none. The VM can belong
    /// to another one: see [`VmDirectory::store`].
    selected_store: Option<ImageStore>,
}

/// The lock of a VM directory. The VM process inherits it.
#[derive(Debug)]
pub(crate) struct Lock(File);

impl Lock {
    /// Returns the lock for the standard input of a new process.
    pub(crate) fn to_stdio(&self) -> io::Result<Stdio> {
        self.0.try_clone().map(Stdio::from)
    }

    /// Returns the lock as a file, to send to another process.
    pub(crate) fn to_file(&self) -> io::Result<OwnedFd> {
        self.0.try_clone().map(OwnedFd::from)
    }
}

/// The result of an attempt to acquire the lock of an existing directory.
#[derive(Debug)]
enum Attempt {
    /// The lock was free.
    Acquired(Lock),
    /// Another process holds the lock.
    Held,
    /// The directory contains no lock file, or does not exist.
    NoFile,
}

impl VmDirectory {
    /// Returns the directory at a path, for the VM with this name. `store` is the image store for a
    /// new VM.
    pub(super) fn new(path: PathBuf, name: String, store: Option<ImageStore>) -> Self {
        Self {
            path,
            name,
            selected_store: store,
        }
    }

    /// Returns the name of the VM.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Returns the path of the API socket.
    pub(crate) fn api_socket(&self) -> PathBuf {
        self.path.join(API_SOCKET)
    }

    /// Returns the default path of the vsock device's Unix socket.
    pub(crate) fn vsock_socket(&self) -> PathBuf {
        self.path.join(VSOCK_SOCKET)
    }

    /// Returns whether `path` is the default vsock socket of the VM with this name, in the runtime
    /// directory of any user.
    pub(crate) fn is_vsock_socket_of(name: &str, path: &Path) -> bool {
        path.ends_with(Path::new("kiln").join(name).join(VSOCK_SOCKET))
    }

    /// Returns the path of the console log.
    pub(crate) fn console_log(&self) -> PathBuf {
        self.path.join("console.log")
    }

    /// Returns the path of the log of Kiln itself.
    pub(crate) fn kiln_log(&self) -> PathBuf {
        self.path.join("kiln.log")
    }

    /// Returns whether the directory contains a VM.
    pub(crate) fn has_vm(&self) -> bool {
        self.path.join(VM).is_file()
    }

    /// Returns the VM as it was recorded at its creation.
    pub(crate) fn read_vm(&self) -> Result<Vm, Failure> {
        let path = self.path.join(VM);
        let text = fs::read(&path).map_err(|error| not_usable(&path, &error))?;
        Ok(kiln_spec::read_json(&text, UnknownFields::Ignore)?)
    }

    /// Returns the image store that the VM belongs to. It contains the record of the VM, and its
    /// files if it is from a container image. Returns `None` if the user has no store.
    pub(crate) fn store(&self) -> Result<Option<ImageStore>, Failure> {
        // An earlier version of Kiln removes a VM without removing this file.
        let own = if self.has_vm() {
            store_path::read(&self.path.join(STORE))?
        } else {
            None
        };
        // VMs of Kiln 1.0 do not name their store.
        Ok(own.or_else(|| self.selected_store.clone()))
    }

    /// Records the image store of the VM. The caller holds the lock.
    fn write_store(&self, store: &ImageStore) -> Result<(), Failure> {
        let unfinished = self.path.join("store.new");
        store_path::write(&self.path.join(STORE), &unfinished, store)
    }

    /// Records the VM. It is visible in `kiln ps` from now on. Also updates the record on the disk,
    /// if there is one.
    pub(crate) fn write_vm(&self, vm: &Vm) -> Result<(), Failure> {
        self.write_document(vm)?;
        self.update_record(vm)
    }

    /// Writes `vm.json`.
    fn write_document(&self, vm: &Vm) -> Result<(), Failure> {
        let path = self.path.join(VM);
        let write = || {
            // The rename is atomic, so a reader never finds an incomplete file.
            let unfinished = self.path.join("vm.json.new");
            fs::write(&unfinished, serde_json::to_vec_pretty(vm)?)?;
            fs::rename(&unfinished, &path)
        };
        write().map_err(|error| not_usable(&path, &error))
    }

    /// Returns whether the process waits, or has waited until it was killed, for a VM.
    pub(crate) fn is_waiting(&self) -> bool {
        self.path.join(WAITING).is_file() && !self.has_vm()
    }

    /// Returns whether the directory contains a VM, or its process waits for one.
    pub(super) fn is_existing_or_expected(&self) -> bool {
        self.has_vm() || self.is_waiting()
    }

    /// Records that the process of this directory waits for a VM.
    pub(crate) fn mark_as_waiting(&self) -> Result<(), Failure> {
        let path = self.path.join(WAITING);
        fs::write(&path, "").map_err(|error| not_usable(&path, &error))
    }

    /// Records that the VM has arrived.
    pub(crate) fn unmark_as_waiting(&self) -> Result<(), Failure> {
        let path = self.path.join(WAITING);
        fs::remove_file(&path).map_err(|error| not_usable(&path, &error))
    }

    /// Opens a log file for appending.
    pub(crate) fn open_log(path: &Path) -> Result<File, Failure> {
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(path);
        file.map_err(|error| not_usable(path, &error))
    }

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
        let lock = self.make_and_lock();
        let lock = lock.map_err(|error| not_usable(&self.path, &error))?;
        let lock = lock.filter(|_| !self.has_vm()).ok_or_else(taken)?;
        self.remove_temporary_files()?;
        if let Some(store) = &self.selected_store {
            self.write_store(store)?;
        }
        Ok(Claim {
            directory: self,
            lock: Some(lock),
        })
    }

    /// Creates the directory if necessary, and returns its lock, or `None` if another process holds
    /// the lock.
    fn make_and_lock(&self) -> io::Result<Option<Lock>> {
        loop {
            // Only the current user has access.
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.path)?;
            let path = self.path.join(LOCK);
            let mut options = OpenOptions::new();
            let file = match options.append(true).create(true).mode(0o600).open(&path) {
                Ok(file) => file,
                // Another process has removed the directory in the meantime.
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            match file.try_lock() {
                Ok(()) if is_at(&file, &path)? => return Ok(Some(Lock(file))),
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
    }

    /// Waits for the end of the VM process, and returns the lock. Returns `None` if the process has
    /// removed the directory.
    pub(crate) fn lock_after_end(&self) -> Result<Option<Lock>, Failure> {
        let started = Instant::now();
        loop {
            match self.try_lock()? {
                Attempt::Acquired(lock) => return Ok(Some(lock)),
                Attempt::NoFile => return Ok(None),
                Attempt::Held if started.elapsed() < PATIENCE => thread::sleep(INTERVAL),
                Attempt::Held => return Err(self.not_ended_in_time()),
            }
        }
    }

    /// Returns the failure for a process that holds the lock for too long.
    fn not_ended_in_time(&self) -> Failure {
        Failure {
            code: ErrorCode::ProcessNotAnswering,
            detail: format!("the process of `{}` has not ended in time", self.name),
            fix: None,
        }
    }

    /// Attempts to acquire the lock without creating the directory.
    fn try_lock(&self) -> Result<Attempt, Failure> {
        let path = self.path.join(LOCK);
        let failed = |error| not_usable(&path, &error);
        loop {
            let file = match OpenOptions::new().append(true).open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Attempt::NoFile),
                Err(error) => return Err(failed(error)),
            };
            match file.try_lock() {
                Ok(()) if is_at(&file, &path).map_err(failed)? => {
                    return Ok(Attempt::Acquired(Lock(file)));
                }
                // Another process has replaced the directory in the meantime.
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Ok(Attempt::Held),
                Err(TryLockError::Error(error)) => return Err(failed(error)),
            }
        }
    }

    /// Removes the directory if it is abandoned: its process was killed before it recorded the VM.
    pub(super) fn remove_if_abandoned(&self) -> Result<(), Failure> {
        if self.has_vm() || !self.has_minimum_age() {
            return Ok(());
        }
        match self.try_lock()? {
            Attempt::Acquired(lock) if !self.has_vm() => {
                self.remove_temporary_files()?;
                self.remove(lock)
            }
            Attempt::Acquired(_) | Attempt::Held => Ok(()),
            Attempt::NoFile => self.remove_empty(),
        }
    }

    /// Returns whether the directory has not changed for [`MINIMUM_AGE`].
    fn has_minimum_age(&self) -> bool {
        let changed = fs::metadata(&self.path).and_then(|metadata| metadata.modified());
        let age = changed.map(|changed| changed.elapsed().unwrap_or_default());
        age.is_ok_and(|age| age >= MINIMUM_AGE)
    }

    /// Removes the temporary files of a process that was killed while it waited for a VM, or while
    /// it replaced a socket or a document. The caller holds the lock.
    fn remove_temporary_files(&self) -> Result<(), Failure> {
        let failed = |error| not_usable(&self.path, &error);
        for entry in fs::read_dir(&self.path).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            if entry.file_name().to_str().is_some_and(is_temporary) {
                fs::remove_file(entry.path()).map_err(failed)?;
            }
        }
        Ok(())
    }

    /// Returns the paths that [`VmDirectory::remove`] removes.
    pub(crate) fn own_paths(&self) -> OwnPaths {
        OwnPaths {
            files: FILES.iter().map(|name| self.path.join(name)).collect(),
            directory: Some(self.path.clone()),
        }
    }

    /// Removes Kiln's files and the directory. This method uses only operations that a confined
    /// control thread may perform.
    pub(crate) fn remove(&self, _lock: Lock) -> Result<(), Failure> {
        for name in FILES {
            let path = self.path.join(name);
            match fs::remove_file(&path) {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    return Err(not_usable(&path, &error));
                }
                _ => {}
            }
        }
        self.remove_empty()
    }

    /// Removes the directory, unless it contains a file.
    fn remove_empty(&self) -> Result<(), Failure> {
        match fs::remove_dir(&self.path) {
            // Another process is creating a VM with the same name, or the directory contains a
            // foreign file.
            Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => Ok(()),
            result => result.map_err(|error| not_usable(&self.path, &error)),
        }
    }
}

/// Returns whether a name is that of a temporary file: `waiting`, or the name of a socket,
/// `vm.json` or `store` with an additional suffix, such as `api.sock.4711`.
fn is_temporary(name: &str) -> bool {
    if name == WAITING {
        return true;
    }
    let replaced = [VM, STORE, API_SOCKET, VSOCK_SOCKET];
    let mut suffixes = replaced.iter().filter_map(|file| name.strip_prefix(file));
    suffixes.any(|suffix| suffix.starts_with(['.', '~']))
}

/// Returns whether a path still refers to an open file.
fn is_at(file: &File, path: &Path) -> io::Result<bool> {
    let is_same = |there: fs::Metadata| {
        let here = file.metadata()?;
        Ok((here.dev(), here.ino()) == (there.dev(), there.ino()))
    };
    match fs::metadata(path) {
        Ok(there) => is_same(there),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The reserved directory of a new VM, or of a VM in this process. The directory is removed on
/// drop, unless it is kept.
#[derive(Debug)]
pub(crate) struct Claim {
    /// The directory.
    directory: VmDirectory,
    /// The lock, until the directory is kept.
    lock: Option<Lock>,
}

impl Claim {
    /// Returns the directory of this API socket, if `kiln serve --detach` has reserved it for this
    /// process. The standard input is then the lock.
    pub(crate) fn inherited(api_socket: &Path) -> io::Result<Option<Self>> {
        let path = api_socket.parent().unwrap_or(Path::new(""));
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            return Ok(None);
        };
        let directory = VmDirectory::new(path.to_owned(), name.to_owned(), store_of_user());
        if !directory.is_waiting() {
            return Ok(None);
        }
        let lock = File::from(io::stdin().as_fd().try_clone_to_owned()?);
        let lock = is_at(&lock, &path.join(LOCK))?.then_some(Lock(lock));
        Ok(lock.map(|lock| Self {
            directory,
            lock: Some(lock),
        }))
    }

    /// Returns the directory.
    pub(crate) fn directory(&self) -> &VmDirectory {
        &self.directory
    }

    /// Returns the lock.
    pub(crate) fn lock(&self) -> Option<&Lock> {
        self.lock.as_ref()
    }

    /// Keeps the directory, and releases the lock.
    pub(crate) fn keep(mut self) -> VmDirectory {
        self.lock = None;
        self.directory.clone()
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let Some(lock) = self.lock.take() else {
            return;
        };
        if let Err(failure) = self.directory.remove(lock) {
            log::warn!("{}", failure.detail);
        }
    }
}
