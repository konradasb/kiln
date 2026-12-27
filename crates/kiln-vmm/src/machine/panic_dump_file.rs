//! The file for the crash dump of a guest whose kernel panics.
//!
//! The file is open for the whole life of the machine, because a confined process cannot open
//! files. Its content is replaced only by the next panic.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use kiln_spec::LifecycleSpec;
use rustix::fs::{OFlags, fcntl_getfl};

use super::{MachineError, Parts, PassedFiles};
use crate::snapshot::{SnapshotError, SnapshotFile};

/// Opens the file for a crash dump, if the spec has one.
pub(super) fn open_panic_dump(
    lifecycle: &LifecycleSpec,
    passed: &PassedFiles,
) -> Result<Option<File>, MachineError> {
    let Some(path) = &lifecycle.panic_dump else {
        return Ok(None);
    };
    let file = open(path, passed).map_err(|source| MachineError::OpenPanicDump {
        path: path.clone(),
        source,
    })?;
    Ok(Some(file))
}

/// Opens or creates the file, and locks it, so that two VMs never write to the same file.
fn open(path: &Path, passed: &PassedFiles) -> io::Result<File> {
    let file = if let Some(file) = passed.duplicate(path)? {
        file.into()
    } else {
        let mut options = OpenOptions::new();
        // The previous dump remains until the next panic.
        options.write(true).create(true).truncate(false);
        // The dump contains all secrets in the memory of the guest.
        options.mode(0o600).open(path)?
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("it is not a regular file"));
    }
    if fcntl_getfl(&file)?.contains(OFlags::APPEND) {
        // Linux would ignore the positions of all writes.
        return Err(io::Error::other("the descriptor is open for appending"));
    }
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(io::Error::other("another VM uses it")),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

impl Parts {
    /// Returns the file for the crash dump after a panic, without its previous content.
    pub(crate) fn empty_panic_dump(&self) -> Result<File, SnapshotError> {
        let file = self.panic_dump.as_ref();
        let file = file.ok_or_else(|| io::Error::other("the VM has no file for it"));
        let empty = file.and_then(|file| {
            file.set_len(0)?;
            file.try_clone()
        });
        empty.map_err(|source| SnapshotError::NotWritten {
            file: SnapshotFile::Dump,
            source,
        })
    }
}
