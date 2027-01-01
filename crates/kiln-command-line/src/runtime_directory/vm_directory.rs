//! The directory of a VM.
//!
//! A process must hold the lock of the directory to change it, and the VM process holds this lock
//! until it ends. The name, the disks and the networks of a VM can therefore not be reused while
//! its process is still ending. Commands exclude each other with another lock, in `change_lock`.

mod change_lock;
mod claim;
mod host_identity;
mod process_identity;
mod restoration;
mod store_path;
mod unfinished_fork;
mod unfinished_merge;
mod unfinished_migration;
mod vm_record;

use std::cell::Cell;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use kiln_api::Vm;
use kiln_error_codes::ErrorCode;
use kiln_image_store::ImageStore;
use kiln_spec::{SpecError, UnknownFields};
use rustix::process::Pid;

use super::not_usable;
use crate::control_thread::OwnPaths;
use crate::failure::Failure;
pub(crate) use change_lock::ChangeLock;
pub(crate) use claim::Claim;
use process_identity::has_as_input;
use unfinished_fork::UNFINISHED_FORK;
pub(crate) use unfinished_fork::{Overlays, UnfinishedFork};
use unfinished_merge::UNFINISHED_MERGE;
pub(crate) use unfinished_merge::UnfinishedMerge;
pub(crate) use unfinished_migration::MigrationLock;
use unfinished_migration::UNFINISHED_MIGRATION;
pub(crate) use vm_record::RECORDS;

/// The time limit for the end of the VM process after the stop of the VM.
const PATIENCE: Duration = Duration::from_secs(10);

/// The interval between attempts to acquire the lock.
const INTERVAL: Duration = Duration::from_millis(1);

/// The time during which the removal of the directory by another process can disturb its creation.
const REMOVAL_TIME: Duration = Duration::from_secs(1);

/// The minimum age of an abandoned directory. A process that creates a VM acquires the lock of the
/// new directory within this time.
const MINIMUM_AGE: Duration = Duration::from_secs(10);

/// The files in the directory. The lock is removed last.
const FILES: [&str; 13] = [
    VM,
    UNFINISHED_VM,
    UNFINISHED_FORK,
    UNFINISHED_MERGE,
    UNFINISHED_MIGRATION,
    STORE,
    UNFINISHED_STORE,
    WAITING,
    API_SOCKET,
    VSOCK_SOCKET,
    "console.log",
    "kiln.log",
    LOCK,
];

/// The file with the description of the VM.
const VM: &str = "vm.json";

/// The new description of the VM, before it replaces the previous one.
const UNFINISHED_VM: &str = "vm.json.new";

/// The file with the path of the image store that the VM belongs to.
const STORE: &str = "store";

/// The new file with this path, before it replaces the previous one.
const UNFINISHED_STORE: &str = "store.new";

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

/// The lock of a VM directory. The VM process receives it, and then holds it until its end.
/// Otherwise, the lock ends on drop.
#[derive(Debug)]
pub(crate) struct Lock {
    /// The locked file.
    file: File,
    /// Whether the lock must outlast this value, because a process has it as its standard input or
    /// has received it in a message.
    is_shared: Cell<bool>,
}

impl Lock {
    /// Returns the lock in a file that this process has locked.
    fn of(file: File) -> Self {
        Self {
            file,
            is_shared: Cell::new(false),
        }
    }

    /// Returns the lock in the standard input of this process, which holds it until its end.
    fn inherited(file: File) -> Self {
        Self {
            file,
            is_shared: Cell::new(true),
        }
    }

    /// Returns the lock for the standard input of a new process.
    pub(crate) fn to_stdio(&self) -> io::Result<Stdio> {
        self.to_file().map(Stdio::from)
    }

    /// Returns the lock as a file, to send to another process.
    pub(crate) fn to_file(&self) -> io::Result<OwnedFd> {
        self.is_shared.set(true);
        self.file.try_clone().map(OwnedFd::from)
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // A child process that starts now would keep a lock that only ends with the open file. The
        // kernel does not refuse to release a lock.
        if !self.is_shared.get() {
            let _ = self.file.unlock();
        }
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
        let vm = kiln_spec::read_json(&text, UnknownFields::Ignore);
        vm.map_err(|error| damaged_record(&path, &self.name, &error))
    }

    /// Returns whether Kiln cannot read the document of the VM in this directory.
    pub(crate) fn has_damaged_document(&self) -> bool {
        self.has_vm() && self.read_vm().is_err()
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
        let unfinished = self.path.join(UNFINISHED_STORE);
        store_path::write(&self.path.join(STORE), &unfinished, store)
    }

    /// Records the VM. It is visible in `kiln ps` from now on. Also updates the record on the disk,
    /// if there is one.
    pub(crate) fn write_vm(&self, vm: &Vm) -> Result<(), Failure> {
        self.write_document(vm)?;
        self.update_record(vm)
    }

    /// Checks that [`Self::write_vm`] will succeed, for a change of the VM that cannot be undone.
    /// The runtime directory is often on a small file system in memory, which can be full. So can
    /// the disk with the record.
    pub(crate) fn check_writable(&self, vm: &Vm) -> Result<(), Failure> {
        let unfinished = self.path.join(UNFINISHED_VM);
        let write = || {
            let document = serde_json::to_vec_pretty(vm)?;
            // The change can add to the document.
            let written = fs::write(&unfinished, [&document[..], &document].concat());
            // A failed write leaves the file too.
            let removed = fs::remove_file(&unfinished);
            written.and(removed)
        };
        write().map_err(|error| not_usable(&unfinished, &error))?;
        self.check_record_writable(vm)
    }

    /// Writes `vm.json`.
    fn write_document(&self, vm: &Vm) -> Result<(), Failure> {
        let path = self.path.join(VM);
        let write = || {
            // The rename is atomic, so a reader never finds an incomplete file.
            let unfinished = self.path.join(UNFINISHED_VM);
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

    /// Removes the record that the process waits, after [`Self::write_vm`] or
    /// [`Self::write_background_vm`]. A failure is only logged, because the record has no effect in
    /// a directory with a VM.
    pub(crate) fn unmark_as_waiting(&self) {
        let path = self.path.join(WAITING);
        if let Err(error) = fs::remove_file(&path) {
            log::warn!("cannot remove {}: {error}", path.display());
        }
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

    /// Creates the directory if necessary, and returns its lock, or `None` if another process holds
    /// the lock.
    fn make_and_lock(&self) -> io::Result<Option<Lock>> {
        let started = Instant::now();
        loop {
            // Only the current user has access.
            let created = DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.path);
            let path = self.path.join(LOCK);
            let mut options = OpenOptions::new();
            let options = options.append(true).create(true).mode(0o600);
            let file = match created.and_then(|()| options.open(&path)) {
                Ok(file) => file,
                // Another process has removed the directory in the meantime. An error with another
                // cause, such as a symbolic link without a target, remains.
                Err(error) if is_from_removal(&error) && started.elapsed() < REMOVAL_TIME => {
                    continue;
                }
                Err(error) => return Err(error),
            };
            match file.try_lock() {
                Ok(()) if is_at(&file, &path)? => return Ok(Some(Lock::of(file))),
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
                    return Ok(Attempt::Acquired(Lock::of(file)));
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
                self.remove(&lock)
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

    /// Removes the VM from the list of VMs, before its other files. Its name remains reserved.
    pub(crate) fn unlist(&self, _lock: &Lock) -> Result<(), Failure> {
        remove_file_if_present(&self.path.join(VM))
    }

    /// Returns whether the process with this ID holds the lock, as its standard input. Returns
    /// false if the user may not examine the process.
    pub(crate) fn is_locked_by(&self, process: Pid) -> bool {
        has_as_input(process, &self.path.join(LOCK)).unwrap_or(false)
    }

    /// Returns whether the VM process with this ID is `kiln run` in the foreground, which holds the
    /// lock in another way than a background process. Returns false if the user may not examine the
    /// process.
    pub(crate) fn is_in_foreground(&self, process: Pid) -> bool {
        has_as_input(process, &self.path.join(LOCK)).is_ok_and(|is_input| !is_input)
    }

    /// Removes Kiln's files and the directory. This method uses only operations that a confined
    /// control thread may perform.
    pub(crate) fn remove(&self, _lock: &Lock) -> Result<(), Failure> {
        for name in FILES {
            remove_file_if_present(&self.path.join(name))?;
        }
        self.remove_empty()
    }

    /// Removes the directory, unless it contains a file.
    fn remove_empty(&self) -> Result<(), Failure> {
        match fs::remove_dir(&self.path) {
            // Another process is creating a VM with the same name, or the directory contains a
            // foreign file. Another command can also have removed the directory.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::DirectoryNotEmpty | ErrorKind::NotFound
                ) =>
            {
                Ok(())
            }
            result => result.map_err(|error| not_usable(&self.path, &error)),
        }
    }
}

/// Removes a file, if it exists.
fn remove_file_if_present(path: &Path) -> Result<(), Failure> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(not_usable(path, &error)),
        _ => Ok(()),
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

/// Returns whether the simultaneous removal of a directory can be the cause of an error in its
/// creation or that of a file in it.
fn is_from_removal(error: &io::Error) -> bool {
    match error.kind() {
        // The second error occurs if the directory existed at first, and was missing when
        // `DirBuilder` checked its type.
        ErrorKind::NotFound | ErrorKind::AlreadyExists => true,
        // macOS returns this error for a new file in a directory that is being removed.
        ErrorKind::InvalidInput => cfg!(target_os = "macos"),
        _ => false,
    }
}

/// Returns the failure for a file about the VM `name` with invalid content.
fn damaged_record(path: &Path, name: &str, error: &SpecError) -> Failure {
    let fix = format!(
        "use the version of Kiln that wrote it, or delete the VM and its data with \
         `kiln rm {name}`"
    );
    // The error can quote the content of the file.
    let detail = format!("cannot use the record {}: {error}", path.display());
    Failure::of(ErrorCode::RuntimeDirectoryNotUsable, &detail, Some(fix))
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
