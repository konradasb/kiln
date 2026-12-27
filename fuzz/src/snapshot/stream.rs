//! Snapshot streams from an untrusted sender.

use arbitrary::Arbitrary;
use kiln_snapshot::{
    CHANGED_PAGES_FILE, Checksum, MEMORY_FILE, STATE_FILE, SavedDisk, SnapshotId, SnapshotSink,
    SnapshotStream, StreamError, StreamWriter, write_state,
};
use serde_json::Value;

use super::{DISK, Snapshot, description};

/// The records of a stream after `state`.
#[derive(Arbitrary, Debug)]
pub(super) struct Records<'data> {
    /// The snapshot, whose defect is ignored.
    snapshot: Snapshot,
    /// The files after `state`.
    files: Vec<StreamedFile<'data>>,
}

/// A file in a stream.
#[derive(Arbitrary, Debug)]
struct StreamedFile<'data> {
    /// The name.
    name: FileName,
    /// The length in units of 512 bytes, so that the correct length of the memory is likely.
    length: u16,
    /// The data records, with their positions.
    content: Vec<(u16, &'data [u8])>,
}

/// The name of a file in a stream.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum FileName {
    /// A second `state`.
    State,
    /// The memory.
    Memory,
    /// The page map.
    ChangedPages,
    /// The disk.
    Disk,
    /// A file in another directory.
    Outside,
}

impl Records<'_> {
    /// Writes the stream.
    pub(super) fn to_stream(&self) -> Vec<u8> {
        let mut description = description(0);
        if let Some(parent) = self.snapshot.parent {
            description.parent = Some(SnapshotId::from_random([parent; 16]));
            description.changed_pages_crc32 = Some(Checksum::of(b""));
        }
        let mut state = Vec::new();
        // A contradictory header cannot be written. The state is empty in this case.
        let _ = write_state(&mut state, &description, &Value::Null);
        let mut stream = Vec::new();
        let mut writer = StreamWriter::new(&mut stream).unwrap();
        writer.write_file(STATE_FILE, &state).unwrap();
        for file in &self.files {
            let disk = SavedDisk::file_name(DISK);
            let name = match file.name {
                FileName::State => STATE_FILE,
                FileName::Memory => MEMORY_FILE,
                FileName::ChangedPages => CHANGED_PAGES_FILE,
                FileName::Disk => &disk,
                FileName::Outside => "../outside",
            };
            writer
                .begin_file(name, u64::from(file.length) * 512)
                .unwrap();
            for (position, data) in &file.content {
                writer.write_data((*position).into(), data).unwrap();
            }
        }
        writer.finish().unwrap();
        stream
    }
}

/// Checks the calls from a stream to its sink.
#[derive(Default)]
struct CheckingSink {
    /// The files in order, with their lengths.
    files: Vec<(String, u64)>,
    /// The end of the last data record.
    end: u64,
}

impl SnapshotSink for CheckingSink {
    type Error = StreamError;

    fn begin_file(&mut self, name: &str, bytes: u64) -> Result<(), StreamError> {
        assert!(!name.contains('/'));
        self.files.push((name.to_owned(), bytes));
        self.end = 0;
        Ok(())
    }

    fn write_data(&mut self, position: u64, data: &[u8]) -> Result<(), StreamError> {
        assert!(position >= self.end);
        self.end = position + u64::try_from(data.len()).unwrap();
        assert!(self.end <= self.files.last().unwrap().1);
        Ok(())
    }
}

/// Parses an arbitrary stream. A complete stream contains exactly the files that its state
/// announces.
pub(super) fn check_stream(stream: &[u8]) {
    let Ok(stream) = SnapshotStream::open(stream) else {
        return;
    };
    let description = stream.description().clone();
    let mut sink = CheckingSink::default();
    if stream.read_files(&mut sink).is_ok() {
        let has_map = usize::from(description.parent.is_some());
        assert_eq!(sink.files.len(), has_map + 1 + description.disks.len());
        assert_eq!(
            sink.files[has_map],
            (MEMORY_FILE.to_owned(), description.memory_bytes)
        );
    }
}
