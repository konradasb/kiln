//! The errors of snapshots and restores.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use kiln_block::DiskError;
use kiln_error_codes::ErrorCode;
use kiln_image::ImageError;
use kiln_memory::MemoryError;
use kiln_migration::MigrationError;
use kiln_snapshot::{ReadError, SnapshotId, StreamError, WriteError};
use thiserror::Error;

use super::SnapshotFile;
use crate::machine::{code_of_disk_error, is_host_exhausted};
use crate::{MachineError, VmState};

/// An error of a snapshot or of a merge of disk layers. The VM is unchanged.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SnapshotError {
    /// The guest is not running or paused.
    #[error("the VM is {state}, so its state cannot be saved")]
    NothingToSave {
        /// The state of the VM.
        state: VmState,
    },
    /// The snapshot must contain this disk, because the data in its temporary overlay is not
    /// available elsewhere.
    #[error("the snapshot must contain the disk `{disk}`, which has a temporary overlay")]
    NoFileForDisk {
        /// The ID of the disk.
        disk: String,
    },
    /// The snapshot cannot contain this disk.
    #[error("the snapshot cannot contain the disk `{disk}`: {problem}")]
    WrongDisk {
        /// The ID of the disk.
        disk: String,
        /// The reason.
        problem: &'static str,
    },
    /// A migration cannot copy the overlay of this disk.
    #[error("the migration cannot copy the overlay of the disk `{disk}`: {problem}")]
    OverlayNotCopyable {
        /// The ID of the disk.
        disk: String,
        /// The reason.
        problem: &'static str,
    },
    /// The overlay of a disk cannot be read for a migration.
    #[error("cannot read the overlay of the disk `{disk}`: {source}")]
    OverlayNotRead {
        /// The ID of the disk.
        disk: String,
        /// The reason.
        source: io::Error,
    },
    /// The back end of a vhost-user device has state of its own, and cannot save it.
    #[error("the back end of the vhost-user device `{device}` cannot save its state")]
    StateInBackEnd {
        /// The ID of the device.
        device: String,
    },
    /// The state of a PCI device of the host cannot be read.
    #[error("the state of the host device `{device}` cannot be saved")]
    StateInHostDevice {
        /// The ID of the device.
        device: String,
    },
    /// A snapshot of the VM is in progress.
    #[error("a snapshot of the VM is in progress")]
    InProgress,
    /// A migration has already read the settings of the VM.
    #[error("the VM is migrating, and the destination would not receive a change of its settings")]
    SettingsSent,
    /// A debugger is attached to the VM, and controls when the guest runs.
    #[error("a debugger is attached to the VM")]
    DebuggerAttached,
    /// An incremental snapshot is not possible, because the VM does not track changes.
    #[error("the VM does not track changes of its memory")]
    NotTracked,
    /// An incremental snapshot with this parent is not possible.
    #[error("the changes since the snapshot {parent} are unknown: {}", known_since(*.last))]
    ChangesUnknown {
        /// The requested parent.
        parent: SnapshotId,
        /// The only possible parent, if there is one.
        last: Option<SnapshotId>,
    },
    /// The snapshot cannot be written to this file.
    #[error("cannot write the {file}: the file {problem}")]
    WrongFile {
        /// The file.
        file: SnapshotFile,
        /// The reason.
        problem: &'static str,
    },
    /// The state cannot be written.
    #[error("cannot write the state: {0}")]
    State(#[from] WriteError),
    /// The memory cannot be written.
    #[error(transparent)]
    Memory(#[from] MemoryError),
    /// A file cannot be written or synchronized.
    #[error("cannot write the {file}: {source}")]
    NotWritten {
        /// The file.
        file: SnapshotFile,
        /// The reason.
        source: io::Error,
    },
    /// The persistent overlay of a disk, or the image of a pmem device, does not contain all writes
    /// of the guest.
    #[error("cannot write the last data of the {device}: {source}")]
    DiskNotWritten {
        /// The kind and the ID of the device.
        device: String,
        /// The reason.
        source: io::Error,
    },
    /// The state of the machine cannot be read.
    #[error(transparent)]
    Machine(#[from] MachineError),
    /// The migration has failed. The guest continues on this host.
    #[error("the migration failed, and the VM stays at the source: {0}")]
    Migration(#[from] MigrationError),
    /// The migration failed after the disks were unlocked, and another VM has locked one of them
    /// since. The VM stays paused at the source.
    #[error("{failure}. The VM is paused, because its disks are in use: {source}")]
    NotTakenBack {
        /// The reason for the failure.
        failure: Box<Self>,
        /// The reason why the disks cannot be locked again.
        source: Box<MachineError>,
    },
    /// A device of the VM does not support migration.
    #[error("the VM cannot be migrated: {problem}")]
    NotMigratable {
        /// The reason.
        problem: &'static str,
    },
    /// The guest writes too fast to its memory or its copied disks for a migration with a short
    /// pause, or the storage of the destination is too slow.
    #[error(
        "the guest writes so fast that the migration would pause it for about {} ms, and the \
         limit is {} ms", expected.as_millis(), limit.as_millis()
    )]
    PauseTooLong {
        /// The probable duration of the pause.
        expected: Duration,
        /// The maximum duration.
        limit: Duration,
    },
    /// The connection ended during the handover, so the guest may run on the destination.
    #[error(
        "the connection ended during the handover, so the VM may run on the destination: {source}"
    )]
    OutcomeUnknown {
        /// The reason.
        source: MigrationError,
    },
    /// The layers of a disk cannot be merged.
    #[error("cannot merge the disk layers: {source}")]
    LayersNotMerged {
        /// The reason.
        source: DiskError,
    },
    /// The VM has stopped, or the guest has rebooted, before the layers of a disk were merged.
    #[error("the VM stopped or rebooted before the disk layers were merged")]
    MergeInterrupted,
    /// The snapshot was cancelled, or the VM has stopped.
    #[error("the VM stopped before the snapshot was complete")]
    Interrupted,
}

impl SnapshotError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NothingToSave { .. } => ErrorCode::StateNotAllowed,
            Self::NoFileForDisk { .. }
            | Self::WrongDisk { .. }
            | Self::OverlayNotCopyable { .. } => ErrorCode::DiskNotSaveable,
            Self::StateInBackEnd { .. } | Self::StateInHostDevice { .. } => {
                ErrorCode::HiddenByBackEnd
            }
            Self::InProgress | Self::SettingsSent => ErrorCode::SnapshotInProgress,
            Self::DebuggerAttached => ErrorCode::DebuggerAttached,
            Self::NotTracked | Self::ChangesUnknown { .. } => ErrorCode::ChangesUnknown,
            Self::WrongFile { .. }
            | Self::State(_)
            | Self::Memory(_)
            | Self::NotWritten { .. }
            | Self::OverlayNotRead { .. }
            | Self::DiskNotWritten { .. } => ErrorCode::SnapshotNotWritten,
            Self::Machine(error) => error.code(),
            Self::NotTakenBack { source, .. } => source.code(),
            Self::Migration(error) => error.code(),
            Self::NotMigratable { .. } => ErrorCode::MigrationNotSupported,
            Self::PauseTooLong { .. } => ErrorCode::MigrationPauseTooLong,
            Self::OutcomeUnknown { .. } => ErrorCode::MigrationOutcomeUnknown,
            Self::LayersNotMerged { source } => code_of_disk_error(source),
            Self::Interrupted | Self::MergeInterrupted => ErrorCode::SnapshotInterrupted,
        }
    }

    /// Returns a remedy, if the message does not contain one.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        let fix = match self {
            Self::Machine(error) => return error.fix(),
            Self::NoFileForDisk { .. } => {
                "send a file for the disk; the SDKs and `kiln snapshot create` do this"
            }
            Self::NotTracked => "set `memory.track_changes` to true in the spec, or at a restore",
            Self::ChangesUnknown { last: None, .. } => "create a full snapshot first",
            Self::ChangesUnknown { .. } => {
                "create a full snapshot, or use that snapshot as the parent"
            }
            Self::NotTakenBack { .. } => {
                "end the other VM with this disk, and then resume this one"
            }
            Self::PauseTooLong { .. } => "allow a longer pause, or reduce the load in the guest",
            Self::OutcomeUnknown { .. } => {
                "check the destination. If the VM runs there, remove it here. Otherwise, end the \
                 process there first, and then resume the VM here"
            }
            _ => return None,
        };
        Some(fix.to_owned())
    }
}

/// Describes from which snapshot on the changes are known.
fn known_since(last: Option<SnapshotId>) -> String {
    match last {
        Some(last) => format!("only the changes since {last} are known"),
        None => "the VM has no snapshot yet".to_owned(),
    }
}

/// An error of a restore.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RestoreError {
    /// A file of the snapshot cannot be opened.
    #[error("cannot open {}: {source}", path.display())]
    Open {
        /// The path of the file.
        path: PathBuf,
        /// The reason.
        source: io::Error,
    },
    /// The state cannot be read.
    #[error("cannot read {}: {source}", path.display())]
    State {
        /// The path of the file.
        path: PathBuf,
        /// The reason.
        source: ReadError,
    },
    /// The memory file has an incorrect size.
    #[error(
        "{} has a size of {actual} bytes, but the guest memory has {expected} bytes",
        path.display()
    )]
    WrongLength {
        /// The path of the file.
        path: PathBuf,
        /// The actual size in bytes.
        actual: u64,
        /// The expected size in bytes.
        expected: u64,
    },
    /// The snapshot is from a host with another CPU architecture.
    #[error("the snapshot requires a host with the architecture {architecture}")]
    OtherArchitecture {
        /// The architecture of the guest.
        architecture: String,
    },
    /// The parent of an incremental snapshot is missing.
    #[error("{} is incremental to the snapshot {parent}, which was not specified", path.display())]
    NoParent {
        /// The path of the snapshot.
        path: PathBuf,
        /// The ID of the parent.
        parent: SnapshotId,
    },
    /// A file of the snapshot does not match the others.
    #[error("{}: {problem}", path.display())]
    Unsuitable {
        /// The path of the file.
        path: PathBuf,
        /// The problem.
        problem: &'static str,
    },
    /// The snapshot stream cannot be read.
    #[error(transparent)]
    Stream(#[from] StreamError),
    /// The stream is a valid snapshot, but a VM cannot be restored from it directly.
    #[error("the snapshot cannot be restored from a stream: {problem}")]
    StreamNotRestorable {
        /// The reason.
        problem: &'static str,
    },
    /// The contents of a disk in a stream cannot be stored.
    #[error("cannot store {disk}: {source}")]
    DiskNotStored {
        /// The file name of the disk.
        disk: String,
        /// The reason.
        source: io::Error,
    },
    /// The migration of the VM to this process has failed.
    #[error(transparent)]
    Migration(#[from] MigrationError),
    /// The memory cannot be read.
    #[error(transparent)]
    Memory(#[from] MemoryError),
    /// This host cannot restore the machine.
    #[error(transparent)]
    Machine(#[from] MachineError),
}

impl RestoreError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Open { .. } if is_host_exhausted(self) => ErrorCode::HostExhausted,
            Self::Open { .. } | Self::Memory(MemoryError::File { .. }) => {
                ErrorCode::SnapshotNotRead
            }
            Self::Memory(MemoryError::NotSupplied { .. }) => ErrorCode::MemoryNotServed,
            Self::State { source, .. } => source.code(),
            Self::Stream(error) => error.code(),
            Self::Migration(error) => error.code(),
            Self::StreamNotRestorable { .. } => ErrorCode::StreamNotRestorable,
            Self::WrongLength { .. }
            | Self::Unsuitable { .. }
            | Self::Memory(MemoryError::FileTooSmall { .. }) => ErrorCode::SnapshotDamaged,
            Self::NoParent { .. } => ErrorCode::SnapshotParentMissing,
            Self::OtherArchitecture { .. } => ErrorCode::StateNotRestorable,
            Self::Memory(_) | Self::DiskNotStored { .. } => ErrorCode::HostExhausted,
            Self::Machine(error) => error.code(),
        }
    }

    /// Returns a remedy, if the message does not contain one.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::Machine(MachineError::Disk {
                id,
                source: DiskError::Image(ImageError::Open(source)),
                ..
            }) if source.kind() == io::ErrorKind::NotFound => Some(format!(
                "specify the new path of the disk, such as with `--disk {id}=PATH`"
            )),
            Self::Machine(MachineError::Overlay {
                id,
                source: DiskError::Image(ImageError::Open(source)),
                ..
            }) if source.kind() == io::ErrorKind::NotFound => Some(format!(
                "specify a copy of the overlay from the time of the snapshot, such as with \
                 `--disk {id}=overlay=PATH`"
            )),
            Self::Machine(error) => error.fix(),
            Self::Memory(error) => error.fix(),
            Self::Open { source, .. } if source.kind() == io::ErrorKind::NotFound => {
                Some("specify a complete directory that `kiln snapshot create` wrote".to_owned())
            }
            Self::NoParent { .. } => {
                Some("specify the directories of all ancestors, up to the full snapshot".to_owned())
            }
            Self::StreamNotRestorable { .. } => Some(
                "store the stream with `kiln snapshot receive`, and restore the directory"
                    .to_owned(),
            ),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{ActionError, DebuggerError, GuestResourceError, MergedLayerError};

    #[test]
    fn a_missing_disk_can_have_another_path() {
        let (id, path) = ("data".to_owned(), PathBuf::from("/moved"));
        let source = |kind: io::ErrorKind| ImageError::Open(kind.into()).into();
        let overlay = MachineError::Overlay {
            id: id.clone(),
            path: path.clone(),
            source: source(io::ErrorKind::NotFound),
        };
        let missing = RestoreError::from(overlay).fix().unwrap();
        assert!(missing.contains("`--disk data=overlay=PATH`"), "{missing}");
        let fix = |kind| {
            let disk = MachineError::Disk {
                id: id.clone(),
                path: path.clone(),
                source: source(kind),
            };
            RestoreError::from(disk).fix()
        };
        let missing = fix(io::ErrorKind::NotFound).unwrap();
        assert!(missing.contains("`--disk data=PATH`"), "{missing}");
        assert_eq!(fix(io::ErrorKind::PermissionDenied), None);
    }

    #[test]
    fn a_vm_that_cannot_continue_after_its_migration_is_reported() {
        let migration = MigrationError::Damaged("the source is a test");
        let error = SnapshotError::NotTakenBack {
            failure: Box::new(migration.into()),
            source: Box::new(MachineError::OwnerUnknown),
        };
        let text = error.to_string();
        for part in ["stays at the source", "is a test", "is paused"] {
            assert!(text.contains(part), "{text}");
        }
        assert_eq!(error.code(), MachineError::OwnerUnknown.code());
        assert!(error.fix().unwrap().contains("resume"));
    }

    #[test]
    fn lost_memory_has_the_same_fix_in_all_operations() {
        let lost = || {
            MachineError::from(MemoryError::Lost {
                cause: Arc::new(MemoryError::AttachedFileLost),
            })
        };
        let fix = lost().fix();
        assert!(fix.is_some());
        assert_eq!(SnapshotError::from(lost()).fix(), fix);
        assert_eq!(RestoreError::from(lost()).fix(), fix);
        assert_eq!(DebuggerError::from(lost()).fix(), fix);
        assert_eq!(GuestResourceError::from(lost()).fix(), fix);
        assert_eq!(
            MergedLayerError::NotStarted(lost().into()).fix(),
            fix,
            "a merge of layers"
        );
        // An action of the VM stops it after such an error.
        let failed = ActionError::Failed {
            code: lost().code(),
            message: lost().to_string(),
            fix: lost().fix(),
        };
        assert_eq!(DebuggerError::from(failed).fix(), fix);
    }
}
