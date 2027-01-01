//! The write of a snapshot to the files of its directory.

use std::fs::File;
use std::io;
use std::ops::{ControlFlow, Range};
use std::os::unix::fs::FileExt;

use kiln_block::write_copies;
use kiln_file_sync::begin_write_back;
use kiln_memory::{JointSync, fill_small_gaps};
use kiln_trace::try_in_span;

use super::{CopiedDisk, MemoryView, SerializedState, SnapshotJob, not_written};
use crate::events::EventSender;
use crate::snapshot::{SnapshotError, SnapshotFile, SnapshotFiles};

impl SnapshotJob {
    /// Writes the snapshot with this state. On return, all files are durable.
    pub(super) fn write_to_files(
        &self,
        files: &SnapshotFiles,
        state: &SerializedState,
        events: &EventSender,
        joint_sync: &mut JointSync,
    ) -> Result<(), SnapshotError> {
        let SerializedState {
            device_state,
            changed_pages,
        } = state;
        self.write_contents(files, events)?;
        if let (Some(incremental), Some(bytes)) = (&files.incremental, changed_pages) {
            let written = write_and_begin(&incremental.changed_pages, bytes);
            written.map_err(not_written(SnapshotFile::ChangedPages))?;
        }
        // The guest is running again, so this wait does not extend its pause.
        self.write_other_disks(&self.contents.layers)?;
        try_in_span("snapshot.sync", || {
            sync_before_state(files, device_state.len(), joint_sync)
        })?;
        // The snapshot is complete with the state, so the state is last.
        if !self.is_wanted() {
            return Err(SnapshotError::Interrupted);
        }
        let file = &files.state;
        let written = file
            .write_all_at(device_state, 0)
            .and_then(|()| kiln_file_sync::sync_data(file));
        written.map_err(not_written(SnapshotFile::State))
    }

    /// Writes the memory or its changes, and the disks. The guest runs during the copy of the
    /// disks, and also during that of frozen memory.
    fn write_contents(
        &self,
        files: &SnapshotFiles,
        events: &EventSender,
    ) -> Result<(), SnapshotError> {
        self.release_guest_of_frozen_memory(events)?;
        let parts = self.memory_parts();
        let mut may_continue = self.progress(&parts, events);
        match self.contents.view {
            MemoryView::Shared => {
                self.write_memory(files, parts, &mut may_continue)?;
                self.release_guest_of_shared_memory(events)?;
                self.write_disks(files, &mut may_continue)?;
            }
            // The guest waits before it overwrites a sector that has not been copied yet, so the
            // disks are first.
            MemoryView::Frozen => {
                self.write_disks(files, &mut may_continue)?;
                self.write_memory(files, parts, &mut may_continue)?;
            }
        }
        if may_continue(0) {
            Ok(())
        } else {
            Err(SnapshotError::Interrupted)
        }
    }

    /// Writes these parts of the memory.
    fn write_memory(
        &self,
        files: &SnapshotFiles,
        parts: Vec<Range<u64>>,
        may_continue: &mut impl FnMut(u64) -> bool,
    ) -> Result<(), SnapshotError> {
        let memory = &self.contents.memory;
        let written = try_in_span("snapshot.write_memory", || {
            if self.contents.live_copy.is_some() {
                let parts = memory.overwrite_parts_of_file(&files.memory, parts, may_continue);
                return parts.map_err(SnapshotError::from);
            }
            if files.incremental.is_some() {
                fill_small_gaps(&files.memory, &parts)
                    .map_err(not_written(SnapshotFile::Memory))?;
            }
            Ok(memory.write_parts_to_file(&files.memory, parts, may_continue)?)
        })?;
        all_of(written)
    }

    /// Writes the disks.
    fn write_disks(
        &self,
        files: &SnapshotFiles,
        may_continue: &mut impl FnMut(u64) -> bool,
    ) -> Result<(), SnapshotError> {
        let disks = &self.contents.disks;
        let failed = |id: &str| not_written(SnapshotFile::Disk(id.to_owned()));
        let copies = disks.iter().map(|CopiedDisk { id, copy }| {
            let file = files.disks.get(id).ok_or(io::ErrorKind::NotFound.into());
            Ok((copy, file.map_err(failed(id))?))
        });
        let copies: Vec<_> = copies.collect::<Result<_, SnapshotError>>()?;
        let written = try_in_span("snapshot.write_disks", || {
            write_copies(&copies, may_continue)
        });
        let written = written.map_err(|error| {
            let disk = disks.get(error.position);
            failed(disk.map_or("", |disk| &disk.id))(error.source)
        })?;
        all_of(written)
    }
}

/// Returns an error if a cancellation has stopped a write.
fn all_of(written: ControlFlow<()>) -> Result<(), SnapshotError> {
    match written {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => Err(SnapshotError::Interrupted),
    }
}

/// Makes the memory and the set of changed pages durable, while the state consists of zeros, which
/// are not a valid state. `state_length` is the size of the state.
///
/// Most of the time of a synchronization is spent in the journal of the file system, once for each
/// file that has grown. Therefore all files grow first, and the journal is written once. The two
/// files are synced at the same time, so that one flush of the disk is enough for both. The final
/// write of the state replaces the zeros, and does not need the journal.
fn sync_before_state(
    files: &SnapshotFiles,
    state_length: usize,
    joint_sync: &mut JointSync,
) -> Result<(), SnapshotError> {
    let written = write_and_begin(&files.state, &vec![0; state_length]);
    written.map_err(not_written(SnapshotFile::State))?;
    let [memory, changed_pages] = match &files.incremental {
        Some(incremental) => joint_sync.sync(&files.memory, &incremental.changed_pages),
        None => [kiln_file_sync::sync_all(&files.memory), Ok(())],
    };
    memory.map_err(not_written(SnapshotFile::Memory))?;
    changed_pages.map_err(not_written(SnapshotFile::ChangedPages))
}

/// Writes to the beginning of a file, and starts the write-back to the disk.
fn write_and_begin(file: &File, bytes: &[u8]) -> io::Result<()> {
    file.write_all_at(bytes, 0)?;
    begin_write_back(file, 0..u64::try_from(bytes.len()).unwrap_or(u64::MAX))
}
