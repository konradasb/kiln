//! Stores a snapshot stream as a snapshot directory.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;

use thiserror::Error;

use super::{SnapshotSink, SnapshotStream, StreamError};
use crate::{
    CHANGED_PAGES_FILE, Description, FileError, MEMORY_FILE, STATE_FILE, SavedDisk,
    SnapshotDirectory,
};

/// Reasons why a stream cannot be stored as a directory.
#[derive(Debug, Error)]
pub enum ReceiveError {
    /// The stream is not a complete snapshot.
    #[error(transparent)]
    Stream(#[from] StreamError),
    /// A file cannot be created or written.
    #[error(transparent)]
    File(#[from] FileError),
}

/// Stores the snapshot in `input` in a new directory, which only this user can read. The directory
/// is on disk when this returns.
///
/// # Errors
///
/// Fails if the stream is incomplete or damaged, or if the directory exists or cannot be written.
/// No directory is left in that case.
pub fn receive_snapshot(input: impl Read, directory: &Path) -> Result<Description, ReceiveError> {
    let stream = SnapshotStream::open(input)?;
    let description = stream.description().clone();
    let state = stream.state().to_vec();
    let changed_pages = description.parent.map(|_| CHANGED_PAGES_FILE.to_owned());
    let disks = description.disks.iter();
    let names: Vec<String> = [STATE_FILE.to_owned(), MEMORY_FILE.to_owned()]
        .into_iter()
        .chain(changed_pages)
        .chain(disks.map(|disk| SavedDisk::file_name(&disk.id)))
        .collect();
    let mut sink = DirectorySink {
        directory: SnapshotDirectory::create(directory, &names)?,
        current: String::new(),
    };
    stream.read_files(&mut sink)?;
    let DirectorySink { directory, .. } = sink;
    // `state` makes the snapshot complete, so it is written after the others are on disk.
    for name in names.iter().filter(|name| *name != STATE_FILE) {
        directory.write(name, |_| Ok::<_, FileError>(()))?;
    }
    directory.write(STATE_FILE, |mut file| {
        let written = file.write_all(&state);
        written.map_err(|source| FileError {
            path: directory.path_of(STATE_FILE),
            source,
        })
    })?;
    directory.keep();
    Ok(description)
}

/// Writes the files of a stream into a directory.
struct DirectorySink {
    /// The directory.
    directory: SnapshotDirectory,
    /// The name of the current file.
    current: String,
}

impl DirectorySink {
    /// Changes the current file.
    fn change(&self, change: impl FnOnce(&File) -> io::Result<()>) -> Result<(), ReceiveError> {
        let file = self.directory.file(&self.current);
        let changed = file.ok_or(io::ErrorKind::NotFound.into()).and_then(change);
        Ok(changed.map_err(|source| FileError {
            path: self.directory.path_of(&self.current),
            source,
        })?)
    }
}

impl SnapshotSink for DirectorySink {
    type Error = ReceiveError;

    fn begin_file(&mut self, name: &str, bytes: u64) -> Result<(), ReceiveError> {
        name.clone_into(&mut self.current);
        self.change(|file| file.set_len(bytes))
    }

    fn write_data(&mut self, position: u64, data: &[u8]) -> Result<(), ReceiveError> {
        self.change(|file| file.write_all_at(data, position))
    }
}
