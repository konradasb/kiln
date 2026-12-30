//! The files of a new snapshot.

use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};
use std::fs::File;
use std::io;

use kiln_snapshot::{CHANGED_PAGES_FILE, MEMORY_FILE, STATE_FILE, SavedDisk, SnapshotId};

use super::SnapshotError;
use crate::system;

/// The files of a new snapshot, open for writing and empty.
#[derive(Debug)]
pub struct SnapshotFiles {
    /// The machine state.
    pub state: File,
    /// The guest memory.
    pub memory: File,
    /// The additional parts of an incremental snapshot, or `None` for a full snapshot.
    pub incremental: Option<IncrementalFiles>,
    /// The disks in the snapshot, by ID. Each of them must have an overlay. All disks with a
    /// temporary overlay are required.
    pub disks: BTreeMap<String, File>,
}

/// The additional parts of an incremental snapshot.
#[derive(Debug)]
pub struct IncrementalFiles {
    /// The parent, which contains the unchanged pages.
    pub parent: SnapshotId,
    /// The set of pages in this snapshot.
    pub changed_pages: File,
}

/// A file of a snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SnapshotFile {
    /// The machine state.
    State,
    /// The guest memory.
    Memory,
    /// The set of pages in an incremental snapshot.
    ChangedPages,
    /// The contents of the disk with this ID.
    Disk(String),
    /// The stream with all of these files.
    Stream,
    /// The core file of a crash dump.
    Dump,
}

impl Display for SnapshotFile {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::State => formatter.write_str(STATE_FILE),
            Self::Memory => formatter.write_str(MEMORY_FILE),
            Self::ChangedPages => formatter.write_str(CHANGED_PAGES_FILE),
            Self::Disk(id) => formatter.write_str(&SavedDisk::file_name(id)),
            Self::Stream => formatter.write_str("stream"),
            Self::Dump => formatter.write_str("crash dump"),
        }
    }
}

/// Checks that a file is suitable for a part of a snapshot.
pub(super) fn check_empty(name: SnapshotFile, file: &File) -> Result<(), SnapshotError> {
    match problem_of(file) {
        Ok(None) => Ok(()),
        Ok(Some(problem)) => Err(SnapshotError::WrongFile {
            file: name,
            problem,
        }),
        Err(source) => Err(SnapshotError::NotWritten { file: name, source }),
    }
}

/// Returns the reason why a file is unsuitable for a snapshot or a merged layer, if there is one.
pub(crate) fn problem_of(file: &File) -> io::Result<Option<&'static str>> {
    let (kind, size) = system::type_and_size(file)?;
    Ok(if !kind.is_file() {
        Some("is not a regular file")
    } else if size > 0 {
        Some("is not empty")
    } else {
        None
    })
}

impl SnapshotFiles {
    /// Returns all files.
    fn files(&self) -> impl Iterator<Item = (SnapshotFile, &File)> {
        let incremental = self.incremental.as_ref();
        let changed_pages =
            incremental.map(|files| (SnapshotFile::ChangedPages, &files.changed_pages));
        let files = [
            (SnapshotFile::State, &self.state),
            (SnapshotFile::Memory, &self.memory),
        ];
        let disks = self.disks.iter();
        let disks = disks.map(|(id, file)| (SnapshotFile::Disk(id.clone()), file));
        files.into_iter().chain(changed_pages).chain(disks)
    }

    /// Checks that all files are suitable, as far as this is known in advance. The check protects
    /// files that were passed by mistake.
    pub(crate) fn check(&self) -> Result<(), SnapshotError> {
        let mut files = self.files();
        files.try_for_each(|(name, file)| check_empty(name, file))
    }

    /// Removes the content of all files, starting with the state, without which the other files are
    /// not a snapshot.
    pub(crate) fn clear(&self) -> Result<(), SnapshotError> {
        let mut files = self.files();
        files.try_for_each(|(file, content)| {
            let cleared = content.set_len(0);
            cleared.map_err(|source| SnapshotError::NotWritten { file, source })
        })
    }
}
