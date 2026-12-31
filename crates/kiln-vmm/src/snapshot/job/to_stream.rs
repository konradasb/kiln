//! The write of a snapshot to a stream, in the format of `kiln_snapshot::StreamWriter`.

use std::io::{self, Write};

use kiln_snapshot::{CHANGED_PAGES_FILE, MEMORY_FILE, STATE_FILE, SavedDisk, StreamWriter};

use super::super::stream_files::StreamOutput;
use super::{CopiedDisk, SavedContents, SnapshotJob, not_written};
use crate::events::EventSender;
use crate::snapshot::{SnapshotError, SnapshotFile, StreamTarget};
use crate::system;

impl SnapshotJob {
    /// Writes the snapshot with this state and this set of changed pages. On return, the output has
    /// accepted all data.
    pub(super) fn write_to_stream(
        &self,
        target: &StreamTarget,
        state: &[u8],
        changed_pages: Option<&[u8]>,
        events: &EventSender,
    ) -> Result<(), SnapshotError> {
        let written = self.send(target, state, changed_pages, events);
        // A cancellation also causes an error of the output, which is not the actual reason.
        if self.is_wanted() {
            written
        } else {
            Err(SnapshotError::Interrupted)
        }
    }

    /// Writes all records.
    fn send(
        &self,
        target: &StreamTarget,
        state: &[u8],
        changed_pages: Option<&[u8]>,
        events: &EventSender,
    ) -> Result<(), SnapshotError> {
        let SavedContents { memory, disks, .. } = &self.contents;
        let output = StreamOutput::new(&target.output, || self.is_wanted());
        let mut output = output.map_err(failed)?;
        output.write_all(&target.preamble).map_err(failed)?;
        let mut stream = StreamWriter::new(output).map_err(failed)?;
        stream.write_file(STATE_FILE, state).map_err(failed)?;
        if let Some(changed_pages) = changed_pages {
            let written = stream.write_file(CHANGED_PAGES_FILE, changed_pages);
            written.map_err(failed)?;
        }
        let parts = self.memory_parts();
        let mut may_continue = self.progress(&parts, events);
        let begun = stream.begin_file(MEMORY_FILE, memory.whole_file_size());
        begun.map_err(failed)?;
        let sent =
            memory.read_parts_of_whole_file(parts, &mut may_continue, |position, data| {
                stream.write_data(position, data).map_err(failed)
            })?;
        if sent.is_break() {
            return Err(SnapshotError::Interrupted);
        }
        for CopiedDisk { id, copy } in disks {
            let begun = stream.begin_file(&SavedDisk::file_name(id), copy.file_size());
            begun.map_err(failed)?;
            let sent = copy.read(&mut may_continue, |position, data| {
                stream.write_data(position, data)
            });
            if sent.map_err(failed)?.is_break() {
                return Err(SnapshotError::Interrupted);
            }
        }
        let _ = may_continue(0);
        // The files in a stream have a fixed order, so the disks cannot be copied after the
        // resumption of the guest. The stream is complete with its last record, so this check is
        // before it.
        self.release_guest(events)?;
        self.write_other_disks(&self.contents.layers)?;
        if !self.is_wanted() {
            return Err(SnapshotError::Interrupted);
        }
        stream.finish().map_err(failed)?;
        // Only a regular file can be synchronized. For a pipe, the reader is responsible.
        let output = &target.output;
        if system::type_and_size(output).is_ok_and(|(kind, _)| kind.is_file()) {
            output.sync_all().map_err(failed)?;
        }
        Ok(())
    }
}

/// Returns the error for an output that does not accept the data.
fn failed(source: io::Error) -> SnapshotError {
    not_written(SnapshotFile::Stream)(source)
}
