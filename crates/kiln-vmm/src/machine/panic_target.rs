//! The files that Kiln writes when the guest kernel panics: a crash dump or a snapshot.
//!
//! The files are open from the creation of the machine on, because a confined process cannot open
//! files.

mod snapshot_files;

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

use kiln_image::{ImageAccess, ImageError, once_free};
use kiln_spec::VmSpec;
use rustix::fs::{Mode, OFlags, fcntl_getfl};

use super::{MachineError, Parts, PassedFiles};
use crate::regular_files::open_for_output;
use crate::snapshot::{DumpTarget, SnapshotError, SnapshotFile, SnapshotTarget};
use snapshot_files::{has_snapshot, open_snapshot_files};

/// Opens the files for a panic, if the spec has any. Returns `None` if the directory for a snapshot
/// already contains one, which is never replaced.
pub(super) fn open_panic_target(
    spec: &VmSpec,
    passed: &PassedFiles,
) -> Result<Option<SnapshotTarget>, MachineError> {
    if let Some(path) = &spec.lifecycle.panic_dump {
        let file = open_dump(path, passed).map_err(|source| MachineError::OpenPanicDump {
            path: path.clone(),
            source,
        })?;
        return Ok(Some(DumpTarget::File(file).into()));
    }
    let Some(path) = &spec.lifecycle.panic_snapshot else {
        return Ok(None);
    };
    let files = open_snapshot_files(path, &spec.disks, passed);
    let files = files.map_err(|source| MachineError::OpenPanicSnapshot {
        path: path.clone(),
        source,
    })?;
    if files.is_none() {
        log::warn!(
            "{} contains the snapshot of an earlier panic, so the next panic is not saved",
            path.display()
        );
    }
    Ok(files.map(SnapshotTarget::from))
}

/// Opens or creates the file for a crash dump, and locks it.
fn open_dump(path: &Path, passed: &PassedFiles) -> io::Result<File> {
    let file = if let Some(file) = passed.duplicate(path)? {
        file.into()
    } else {
        // The dump contains all secrets in the memory of the guest. The previous dump remains until
        // the next panic.
        open_for_output(path, OFlags::empty(), Mode::RUSR | Mode::WUSR)?
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("it is not a regular file"));
    }
    if fcntl_getfl(&file)?.contains(OFlags::APPEND) {
        // Linux would ignore the positions of all writes.
        return Err(io::Error::other("the descriptor is open for appending"));
    }
    lock(&file)?;
    Ok(file)
}

/// Locks a file, so that two VMs never write to it. A VM can restart before the host has released
/// the files of its killed process, so this function waits for a short time, as for a disk.
fn lock(file: &File) -> io::Result<()> {
    once_free(|| kiln_image::lock(file, ImageAccess::ReadWrite)).map_err(|error| match error {
        ImageError::InUse => io::Error::other("another VM uses it"),
        ImageError::Lock(error) => error,
        error => io::Error::other(error),
    })
}

impl Parts {
    /// Returns whether a panic of the guest is saved.
    pub(crate) fn has_panic_target(&self) -> bool {
        self.panic_target.is_some()
    }

    /// Returns whether this is the target for a panic of the guest.
    pub(super) fn is_panic_target(&self, target: &Arc<SnapshotTarget>) -> bool {
        let own = self.panic_target.as_ref();
        own.is_some_and(|own| Arc::ptr_eq(own, target))
    }

    /// Returns the target for a panic of the guest, without its previous content.
    ///
    /// # Errors
    ///
    /// Fails if there is no target, if it already contains a snapshot, or if its files cannot be
    /// emptied.
    pub(crate) fn empty_panic_target(&self) -> Result<Arc<SnapshotTarget>, SnapshotError> {
        let not_written = |file, source| SnapshotError::NotWritten { file, source };
        let Some(target) = &self.panic_target else {
            let source = io::Error::other("the VM has no files for a panic");
            return Err(not_written(SnapshotFile::State, source));
        };
        // A kill of the VM may have hidden the completion of the snapshot.
        if let SnapshotTarget::Files(files) = &**target
            && has_snapshot(&files.state)
                .map_err(|source| not_written(SnapshotFile::State, source))?
        {
            return Err(SnapshotError::WrongFile {
                file: SnapshotFile::State,
                problem: "contains the snapshot of an earlier panic",
            });
        }
        target.clear()?;
        Ok(Arc::clone(target))
    }

    /// Closes the files of a complete snapshot of a panic. The process can then no longer change
    /// the snapshot, and later panics are not saved. The file of a crash dump stays open for the
    /// next one.
    pub(crate) fn close_panic_snapshot(&mut self) {
        self.panic_target.take_if(|target| !target.is_dump());
    }
}
