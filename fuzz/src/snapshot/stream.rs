//! Snapshot streams from an untrusted sender.

use arbitrary::Arbitrary;
use kiln_snapshot::{
    CHANGED_PAGES_FILE, Checksum, Description, DiskContents, MEMORY_FILE, PageSet, STATE_FILE,
    SavedDisk, SnapshotId, SnapshotSink, SnapshotStream, StreamError, StreamWriter, write_state,
};
use serde_json::Value;

use super::{DISK, Disk, PAGE_COUNT, description};

/// The records of a stream after `state`.
#[derive(Arbitrary, Debug)]
pub(super) struct Records<'data> {
    /// The parent.
    parent: Option<u8>,
    /// The content of the disk, if the snapshot includes the disk.
    disk: Option<Disk>,
    /// The files after `state`.
    files: Vec<StreamedFile<'data>>,
}

/// A file in a stream.
#[derive(Arbitrary, Debug)]
struct StreamedFile<'data> {
    /// The name.
    name: FileName,
    /// The difference to the correct length. A fuzzer rarely guesses the length itself.
    excess: u8,
    /// The data records, with their positions.
    content: Vec<(u16, &'data [u8])>,
}

/// The name of a file in a stream.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum FileName {
    /// The file that the state announces at this place.
    Expected,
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
    /// Returns the description of the snapshot.
    fn description(&self) -> Description {
        let mut description = description(0);
        if let Some(parent) = self.parent {
            description.parent = Some(SnapshotId::from_random([parent; 16]));
            description.changed_pages_crc32 = Some(Checksum::of(b""));
        }
        let disk = self.disk.map(|disk| SavedDisk {
            id: DISK.to_owned(),
            contents: match disk {
                _ if self.parent.is_none() => DiskContents::Full,
                Disk::Full => DiskContents::Full,
                Disk::Changes => DiskContents::Changes,
                Disk::Unchanged => DiskContents::Unchanged,
            },
        });
        description.disks = disk.into_iter().collect();
        description
    }

    /// Writes the stream.
    pub(super) fn to_stream(&self) -> Vec<u8> {
        let description = self.description();
        let disk = SavedDisk::file_name(DISK);
        let map = self.parent.map(|_| CHANGED_PAGES_FILE);
        let mut expected = map.into_iter().chain([MEMORY_FILE, &disk]);
        let mut state = Vec::new();
        // A snapshot that is its own parent cannot be written. The state is empty in this case.
        let _ = write_state(&mut state, &description, &Value::Null);
        let mut stream = Vec::new();
        let mut writer = StreamWriter::new(&mut stream).unwrap();
        writer.write_file(STATE_FILE, &state).unwrap();
        for file in &self.files {
            let expected = expected.next().unwrap_or(MEMORY_FILE);
            let name = match file.name {
                FileName::Expected => expected,
                FileName::State => STATE_FILE,
                FileName::Memory => MEMORY_FILE,
                FileName::ChangedPages => CHANGED_PAGES_FILE,
                FileName::Disk => &disk,
                FileName::Outside => "../outside",
            };
            let length = match name {
                MEMORY_FILE => description.memory_bytes,
                CHANGED_PAGES_FILE => PageSet::file_size(PAGE_COUNT),
                // The state does not contain the length of a disk with content.
                _ => 0,
            };
            writer
                .begin_file(name, length + u64::from(file.excess))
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
/// announces. Returns whether the stream is complete.
pub(super) fn check_stream(stream: &[u8]) -> bool {
    let Ok(stream) = SnapshotStream::open(stream) else {
        return false;
    };
    let description = stream.description().clone();
    let mut sink = CheckingSink::default();
    let is_complete = stream.read_files(&mut sink).is_ok();
    if is_complete {
        let has_map = usize::from(description.parent.is_some());
        assert_eq!(sink.files.len(), has_map + 1 + description.disks.len());
        assert_eq!(
            sink.files[has_map],
            (MEMORY_FILE.to_owned(), description.memory_bytes)
        );
    }
    is_complete
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detects a target whose streams are all refused.
    #[test]
    fn the_expected_files_make_a_complete_stream() {
        for (parent, disk, count) in [
            (None, None, 1),
            (None, Some(Disk::Full), 2),
            (Some(1), None, 2),
            (Some(1), Some(Disk::Changes), 3),
            (Some(1), Some(Disk::Unchanged), 3),
        ] {
            let file = || StreamedFile {
                name: FileName::Expected,
                excess: 0,
                content: vec![(1, b"x")],
            };
            let mut files: Vec<_> = (0..count).map(|_| file()).collect();
            // The disk is empty.
            if disk.is_some() {
                files.last_mut().unwrap().content.clear();
            }
            let records = Records {
                parent,
                disk,
                files,
            };
            assert!(check_stream(&records.to_stream()), "{records:?}");
        }
    }
}
