//! The merge of a chain of snapshots into one snapshot, without a VM.
//!
//! The merged snapshot has the ID of the newest one, because it describes the same machine with the
//! same contents. Descendants of the newest snapshot can thus be restored with the merged one
//! instead. The source snapshots are unchanged, because VMs may still read their memory and disks.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use kiln_block::{DiskError, write_merged_layers};
use kiln_error_codes::ErrorCode;
use kiln_memory::DataSearch;
use kiln_snapshot::{
    CHANGED_PAGES_FILE, Checksum, Description, DiskContents, FileError, MEMORY_FILE, MemoryChain,
    PageSet, ReadError, STATE_FILE, SavedDisk, SnapshotDirectory, SnapshotId, WORKING_SET_FILE,
    WorkingSet, WriteError, read_state, write_state,
};
use serde::Deserialize;
use serde_json::value::RawValue;
use thiserror::Error;

use super::RestoreError;
use super::chain::{Chain, DiskLayers};
use super::job::positions_of;
use super::saved_directory::SavedDirectory;
use crate::machine::{DiskIdentity, check_contents, code_of_disk_error, disk_identities};

/// The maximum number of bytes that are copied between two checks for an interruption.
const COPIED_AT_ONCE: u64 = 64 << 20;

/// An error of a merge.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SnapshotMergeError {
    /// A snapshot cannot be read, or does not match the others.
    #[error(transparent)]
    NotRead(#[from] RestoreError),
    /// The requested parent is not an ancestor of the snapshot.
    #[error("the snapshot {since} is not an ancestor of {}", path.display())]
    NotAncestor {
        /// The path of the newest snapshot.
        path: PathBuf,
        /// The requested parent.
        since: SnapshotId,
    },
    /// The files of a disk cannot be merged.
    #[error("cannot merge the disk `{id}`: {source}")]
    Disk {
        /// The ID of the disk.
        id: String,
        /// The reason.
        source: DiskError,
    },
    /// The state cannot be written.
    #[error("cannot write the state: {0}")]
    State(#[from] WriteError),
    /// A file cannot be created or written.
    #[error(transparent)]
    NotWritten(#[from] FileError),
}

impl SnapshotMergeError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotRead(error) => error.code(),
            Self::NotAncestor { .. } => ErrorCode::ChangesUnknown,
            Self::Disk { source, .. } => code_of_disk_error(source),
            Self::State(_) | Self::NotWritten(_) => ErrorCode::SnapshotNotWritten,
        }
    }

    /// Returns a remedy, if the message does not contain one.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::NotRead(error) => error.fix(),
            _ => None,
        }
    }
}

/// Writes a new snapshot with the contents of the snapshot in `directory` and its ancestors in
/// `parents`, which can be in any order. With `since`, the new snapshot contains only the changes
/// since that ancestor, which becomes its parent.
///
/// # Errors
///
/// Fails if a snapshot is missing, damaged or unreadable, if the new directory exists or cannot be
/// written, or once `is_wanted` returns false. No new directory remains in these cases.
pub fn merge_snapshots(
    directory: &Path,
    parents: &[PathBuf],
    since: Option<SnapshotId>,
    merged: &Path,
    is_wanted: impl Fn() -> bool,
) -> Result<Description, SnapshotMergeError> {
    let source = SavedDirectory::at(directory);
    let parents: Vec<_> = parents
        .iter()
        .map(|path| SavedDirectory::at(path))
        .collect();
    // The merge copies the text of the state, so it also works for other architectures. A parsed
    // state would need up to 100 times as much memory.
    let read = read_state::<Box<RawValue>>(source.open(STATE_FILE)?);
    let (description, state) = read.map_err(|error| RestoreError::State {
        path: source.path_of(STATE_FILE),
        source: error,
    })?;
    let identities = serde_json::from_str::<SavedIdentities>(state.get());
    let identities = identities.map_err(|error| RestoreError::State {
        path: source.path_of(STATE_FILE),
        source: ReadError::InvalidState(error.to_string()),
    })?;
    let contents = Contents::read(&source, &description, &parents, since)?;
    let mut checksum = None;
    let files = SnapshotDirectory::create(merged, &contents.file_names())?;
    if let Some(pages) = &contents.changed_pages {
        let bytes = pages.to_bytes();
        checksum = Some(Checksum::of(&bytes));
        write_file(&files, CHANGED_PAGES_FILE, |mut file| {
            file.write_all(&bytes)
        })?;
    }
    write_file(&files, MEMORY_FILE, |file| {
        contents.write_memory(file, description.memory_bytes, &is_wanted)
    })?;
    if let Some(working_set) = &contents.working_set {
        // The working set refers to the ID of the snapshot, which is unchanged.
        write_file(&files, WORKING_SET_FILE, |mut file| {
            // The file may have become larger since the check of its size.
            io::copy(&mut working_set.take(WorkingSet::MAX_BYTES), &mut file).map(drop)
        })?;
    }
    for (id, layers) in &contents.disks {
        write_disk(&files, id, layers, &identities, &is_wanted)?;
    }
    let description = Description {
        parent: since,
        kiln: env!("CARGO_PKG_VERSION").to_owned(),
        changed_pages_crc32: checksum,
        disks: contents.saved_disks(),
        ..description
    };
    if !is_wanted() {
        let source = io::ErrorKind::Interrupted.into();
        let path = merged.to_owned();
        return Err(FileError { path, source }.into());
    }
    // The snapshot is complete with the state.
    files.write(STATE_FILE, |mut file| {
        write_state(&mut file, &description, &state).map_err(SnapshotMergeError::from)
    })?;
    files.keep();
    Ok(description)
}

/// The part of the machine state that a merge reads. All other parts are skipped.
#[derive(Debug, Deserialize)]
struct SavedIdentities {
    /// The identities of the disks. The merged snapshot keeps them, because a merged layer has the
    /// ID of the highest one.
    #[serde(default, deserialize_with = "disk_identities")]
    disk_identities: Vec<DiskIdentity>,
}

/// The contents of the merged snapshot, without the state.
#[derive(Debug)]
struct Contents {
    /// The files with the memory.
    memory: MemoryChain,
    /// The pages in the snapshot, or `None` for the complete memory.
    changed_pages: Option<PageSet>,
    /// The disks, by ID.
    disks: Vec<(String, DiskLayers)>,
    /// The working set, if the newest snapshot contains one of a permitted size.
    working_set: Option<File>,
}

impl Contents {
    /// Collects the contents, and opens the files with the memory.
    fn read(
        directory: &SavedDirectory,
        description: &Description,
        parents: &[SavedDirectory],
        since: Option<SnapshotId>,
    ) -> Result<Self, SnapshotMergeError> {
        let not_ancestor = |since| SnapshotMergeError::NotAncestor {
            path: directory.path().to_owned(),
            since,
        };
        if since == Some(description.id) {
            return Err(not_ancestor(description.id));
        }
        let chain = Chain::read(directory, description, parents)?.since(since);
        let (memory, changed_pages) = chain.open_memory_to_merge()?;
        if let (Some(since), None) = (since, &changed_pages) {
            return Err(not_ancestor(since));
        }
        let disks = description.disks.iter().map(|disk| {
            let layers = chain.disk_layers(&disk.id)?;
            Ok((disk.id.clone(), layers))
        });
        Ok(Self {
            memory,
            changed_pages,
            disks: disks.collect::<Result<_, RestoreError>>()?,
            working_set: directory.open(WORKING_SET_FILE).ok().filter(is_usable),
        })
    }

    /// Returns the names of the files in the snapshot.
    fn file_names(&self) -> Vec<String> {
        let changed_pages = self.changed_pages.as_ref().map(|_| CHANGED_PAGES_FILE);
        let working_set = self.working_set.as_ref().map(|_| WORKING_SET_FILE);
        let names = [
            Some(STATE_FILE),
            Some(MEMORY_FILE),
            changed_pages,
            working_set,
        ];
        let names = names.into_iter().flatten().map(str::to_owned);
        let disks = self.disks.iter().map(|(id, _)| SavedDisk::file_name(id));
        names.chain(disks).collect()
    }

    /// Returns the description of the disks.
    fn saved_disks(&self) -> Vec<SavedDisk> {
        let disks = self.disks.iter().map(|(id, layers)| SavedDisk {
            id: id.clone(),
            contents: layers.contents,
        });
        disks.collect()
    }

    /// Writes the memory to an empty file. Holes are preserved.
    fn write_memory(
        &self,
        target: &File,
        size: u64,
        is_wanted: impl Fn() -> bool,
    ) -> io::Result<()> {
        target.set_len(size)?;
        let mut search = DataSearch::default();
        let mut copy = |positions| {
            let mut parts = self.memory.parts(positions);
            parts.try_for_each(|(source, part)| {
                copy_data(&mut search, source, target, part, &is_wanted)
            })
        };
        match &self.changed_pages {
            Some(pages) => pages.ranges().map(positions_of).try_for_each(copy)?,
            None => copy(0..size)?,
        }
        // The search cannot distinguish a file that was truncated during the copy from one that
        // ends with a hole.
        self.memory.files().try_for_each(|file| {
            if file.metadata()?.len() < size {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            Ok(())
        })
    }
}

/// Returns whether a restore would read a file with a working set. Any other one is not merged,
/// because it would only use disk space.
fn is_usable(working_set: &File) -> bool {
    let metadata = working_set.metadata();
    metadata.is_ok_and(|metadata| metadata.len() <= WorkingSet::MAX_BYTES)
}

/// Writes a file of the new snapshot, and makes it durable.
fn write_file(
    files: &SnapshotDirectory,
    name: &str,
    write: impl FnOnce(&File) -> io::Result<()>,
) -> Result<(), FileError> {
    files.write(name, |file| {
        write(file).map_err(|source| FileError {
            path: files.path_of(name),
            source,
        })
    })
}

/// Writes the merged contents of a disk. The file of an unchanged disk is empty.
fn write_disk(
    files: &SnapshotDirectory,
    id: &str,
    layers: &DiskLayers,
    identities: &SavedIdentities,
    is_wanted: impl Fn() -> bool,
) -> Result<(), SnapshotMergeError> {
    if layers.contents == DiskContents::Unchanged {
        return Ok(());
    }
    files.write(&SavedDisk::file_name(id), |file| {
        let written = write_merged_layers(&layers.files, file, is_wanted).and_then(|contents| {
            let highest = layers.files.last().map(PathBuf::as_path);
            check_contents(&identities.disk_identities, id, contents, highest)
        });
        written.map_err(|source| SnapshotMergeError::Disk {
            id: id.to_owned(),
            source,
        })
    })
}

/// Copies a range to the same position in another file, which has a hole there. Holes are
/// preserved. The host kernel copies the data directly if possible. The copy fails once `is_wanted`
/// returns false.
fn copy_data<'files>(
    search: &mut DataSearch<'files>,
    mut from: &'files File,
    mut to: &File,
    part: Range<u64>,
    is_wanted: impl Fn() -> bool,
) -> io::Result<()> {
    let mut next = part.start;
    while next < part.end {
        if !is_wanted() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let Some(data) = search.next_data(from, next..part.end)? else {
            return Ok(());
        };
        let end = data.end.min(data.start.saturating_add(COPIED_AT_ONCE));
        let size = end.saturating_sub(data.start);
        for mut file in [from, to] {
            file.seek(SeekFrom::Start(data.start))?;
        }
        if size == 0 || io::copy(&mut Read::by_ref(&mut from).take(size), &mut to)? != size {
            // The file was truncated during the copy.
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        next = end;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
