//! The destination of a snapshot or a crash dump: files, or a stream.

use std::collections::BTreeSet;
use std::fs::File;
use std::os::unix::fs::FileTypeExt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use kiln_core_file::MEMORY_POSITION;
use kiln_memory::FilePlace;
use kiln_snapshot::SnapshotId;
use kiln_spec::DiskSpec;

use super::files::check_empty;
use super::{SnapshotError, SnapshotFile, SnapshotFiles};
use crate::MigrationTarget;

/// The destination of a snapshot.
#[derive(Debug)]
pub enum SnapshotTarget {
    /// The files of a snapshot directory.
    Files(SnapshotFiles),
    /// A pipe, a socket or another open file.
    Stream(StreamTarget),
    /// Another Kiln process, which continues to run the VM. The VM on this side ends.
    Migration(Box<MigrationTarget>),
    /// A crash dump, which only a debugger can read.
    Dump(DumpTarget),
}

/// The destination of a crash dump: an ELF core file with the memory and the registers.
#[derive(Debug)]
pub enum DumpTarget {
    /// A regular file, open for writing and empty.
    File(File),
    /// A pipe, a stream socket or a regular file. The VM is paused until the reader has accepted
    /// all of the dump.
    Stream {
        /// The open file.
        output: File,
        /// The bytes to write to it before the dump, such as the head of an HTTP response.
        preamble: Vec<u8>,
    },
}

/// An open file to which a snapshot is written as a stream.
#[derive(Debug)]
pub struct StreamTarget {
    /// A pipe, a stream socket or a regular file, open for writing.
    pub output: File,
    /// The bytes to write to it before the stream, such as the head of an HTTP response.
    pub preamble: Vec<u8>,
    /// The parent of the snapshot, if it is incremental.
    pub parent: Option<SnapshotId>,
    /// The IDs of the disks in the snapshot. The rules of [`SnapshotFiles::disks`] apply.
    pub disks: BTreeSet<String>,
}

impl From<SnapshotFiles> for SnapshotTarget {
    fn from(files: SnapshotFiles) -> Self {
        Self::Files(files)
    }
}

impl From<StreamTarget> for SnapshotTarget {
    fn from(stream: StreamTarget) -> Self {
        Self::Stream(stream)
    }
}

impl From<MigrationTarget> for SnapshotTarget {
    fn from(migration: MigrationTarget) -> Self {
        Self::Migration(Box::new(migration))
    }
}

impl From<DumpTarget> for SnapshotTarget {
    fn from(dump: DumpTarget) -> Self {
        Self::Dump(dump)
    }
}

impl SnapshotTarget {
    /// Returns a flag for a new operation with this target. A cancellation clears it.
    pub(crate) fn new_flag(&self) -> Arc<AtomicBool> {
        match self {
            Self::Migration(migration) => Arc::clone(migration.is_wanted()),
            Self::Files(_) | Self::Stream(_) | Self::Dump(_) => Arc::new(AtomicBool::new(true)),
        }
    }

    /// Returns the parent of the snapshot, if it is incremental.
    pub(crate) fn parent(&self) -> Option<SnapshotId> {
        match self {
            Self::Files(files) => files.incremental.as_ref().map(|files| files.parent),
            Self::Stream(stream) => stream.parent,
            Self::Migration(_) | Self::Dump(_) => None,
        }
    }

    /// Like [`Self::clear`], but after the error of a snapshot. An incomplete snapshot is useless,
    /// and may have filled the disk.
    pub(crate) fn clear_after_error(&self) {
        // The error of the snapshot is the more important one.
        let _ = self.clear();
    }

    /// Returns whether this is the target of a crash dump, which is never restored.
    pub(crate) fn is_dump(&self) -> bool {
        matches!(self, Self::Dump(_))
    }

    /// Returns the place of the memory, if the target is a file with random access. The memory can
    /// then be copied in several passes.
    pub(crate) fn memory_file(&self) -> Option<FilePlace<'_>> {
        match self {
            Self::Files(files) => Some(FilePlace::from(&files.memory)),
            Self::Dump(DumpTarget::File(file)) => Some(FilePlace {
                file,
                start: MEMORY_POSITION,
            }),
            Self::Dump(DumpTarget::Stream { .. }) | Self::Stream(_) | Self::Migration(_) => None,
        }
    }

    /// Returns whether the snapshot contains this disk.
    pub(crate) fn has_disk(&self, disk: &DiskSpec) -> bool {
        let id = disk.id.as_deref().unwrap_or_default();
        match self {
            Self::Files(files) => files.disks.contains_key(id),
            Self::Stream(stream) => stream.disks.contains(id),
            // The destination opens all other disks itself.
            Self::Migration(_) => disk.temporary_overlay.is_some(),
            Self::Dump(_) => false,
        }
    }

    /// Returns whether a migration copies the persistent overlay of this disk.
    pub(crate) fn copies_overlay_of(&self, disk: &DiskSpec) -> bool {
        match self {
            Self::Migration(migration) => migration.copies_overlay_of(disk),
            Self::Files(_) | Self::Stream(_) | Self::Dump(_) => false,
        }
    }

    /// Returns the IDs of all disks in the snapshot.
    fn disk_ids(&self) -> Vec<&String> {
        match self {
            Self::Files(files) => files.disks.keys().collect(),
            Self::Stream(stream) => stream.disks.iter().collect(),
            Self::Migration(_) | Self::Dump(_) => Vec::new(),
        }
    }

    /// Checks that the files are suitable, as far as this is known in advance.
    pub(crate) fn check(&self) -> Result<(), SnapshotError> {
        match self {
            Self::Files(files) => files.check(),
            Self::Stream(stream) => check_stream(&stream.output),
            Self::Migration(_) => Ok(()),
            Self::Dump(DumpTarget::Stream { output, .. }) => check_stream(output),
            Self::Dump(DumpTarget::File(output)) => check_empty(SnapshotFile::Dump, output),
        }
    }

    /// Removes the content of all files. A stream and a migration have none.
    pub(crate) fn clear(&self) -> Result<(), SnapshotError> {
        match self {
            Self::Files(files) => files.clear(),
            Self::Dump(DumpTarget::File(file)) => {
                file.set_len(0).map_err(|source| SnapshotError::NotWritten {
                    file: SnapshotFile::Dump,
                    source,
                })
            }
            Self::Stream(_) | Self::Migration(_) | Self::Dump(DumpTarget::Stream { .. }) => Ok(()),
        }
    }

    /// Checks that the snapshot contains all required disks of the VM, and only valid ones.
    pub(crate) fn check_disks(&self, disks: &[DiskSpec]) -> Result<(), SnapshotError> {
        if self.is_dump() {
            return Ok(());
        }
        let id_of = |disk: &DiskSpec| disk.id.clone().unwrap_or_default();
        let error = |disk, problem| Err(SnapshotError::WrongDisk { disk, problem });
        for id in self.disk_ids() {
            match disks.iter().find(|disk| id_of(disk) == *id) {
                None => return error(id.clone(), "the VM has no such disk"),
                Some(disk) if !disk.has_overlay() => {
                    return error(id.clone(), "it has no overlay");
                }
                Some(_) => {}
            }
        }
        if let Self::Migration(migration) = self {
            check_copied_overlays(migration, disks)?;
        }
        self.check_temporary_disks(disks)
    }

    /// Checks that the snapshot contains all disks with a temporary overlay, whose content would
    /// otherwise be lost.
    pub(crate) fn check_temporary_disks(&self, disks: &[DiskSpec]) -> Result<(), SnapshotError> {
        if self.is_dump() {
            return Ok(());
        }
        let mut temporary = disks.iter().filter(|disk| disk.temporary_overlay.is_some());
        match temporary.find(|disk| !self.has_disk(disk)) {
            Some(disk) => Err(SnapshotError::NoFileForDisk {
                disk: disk.id.clone().unwrap_or_default(),
            }),
            None => Ok(()),
        }
    }
}

/// Checks that the disks whose overlays are copied have persistent overlays.
fn check_copied_overlays(
    migration: &MigrationTarget,
    disks: &[DiskSpec],
) -> Result<(), SnapshotError> {
    for id in migration.copied_overlays() {
        let disk = disks.iter().find(|disk| disk.id.as_ref() == Some(id));
        let problem = match disk {
            None => "the VM has no such disk",
            Some(disk) if disk.overlay.is_some() => continue,
            Some(disk) if disk.temporary_overlay.is_some() => {
                "it is temporary, and a migration always copies it"
            }
            Some(_) => "the disk has no overlay",
        };
        let disk = id.clone();
        return Err(SnapshotError::OverlayNotCopyable { disk, problem });
    }
    Ok(())
}

/// Checks the type of the output for a stream, which must not be a terminal, for example.
fn check_stream(output: &File) -> Result<(), SnapshotError> {
    let file = SnapshotFile::Stream;
    let kind = match output.metadata() {
        Ok(metadata) => metadata.file_type(),
        Err(source) => return Err(SnapshotError::NotWritten { file, source }),
    };
    if kind.is_fifo() || kind.is_socket() || kind.is_file() {
        return Ok(());
    }
    let problem = "is not a pipe, a socket or a regular file";
    Err(SnapshotError::WrongFile { file, problem })
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::{env, fs, process};

    use super::*;

    #[test]
    fn a_failed_dump_leaves_an_empty_file() {
        let path = env::temp_dir().join(format!("kiln-failed-dump-{}", process::id()));
        let mut file = File::create(&path).unwrap();
        file.write_all(b"the first pages").unwrap();
        SnapshotTarget::from(DumpTarget::File(file)).clear_after_error();
        let content = fs::read(&path);
        fs::remove_file(path).unwrap();
        assert_eq!(content.unwrap(), b"");
    }
}
