//! Tests of valid, damaged and malicious streams.

use std::fs;
use std::path::PathBuf;

use kiln_test_files::TestDirectory;
use proptest::prelude::*;
use serde_json::json;

use super::*;
use crate::state_file::MAX_FILE_BYTES;
use crate::{Checksum, Description, DiskContents, PageSet, SavedDisk, SnapshotId, write_state};

/// The size of the guest's memory: three pages.
const MEMORY_BYTES: u64 = 3 * 4096;

/// The description of an incremental snapshot with two disks, one of which has not changed.
fn description(changed_pages: &[u8]) -> Description {
    let disk = |id: &str, contents| SavedDisk {
        id: id.to_owned(),
        contents,
    };
    Description {
        id: SnapshotId::from_random([1; 16]),
        parent: Some(SnapshotId::from_random([2; 16])),
        kiln: "1.0.0".to_owned(),
        architecture: "x86_64".to_owned(),
        created: "2026-12-23T09:00:00.000Z".to_owned(),
        memory_bytes: MEMORY_BYTES,
        page_bytes: 4096,
        changed_pages_crc32: Some(Checksum::of(changed_pages)),
        disks: vec![
            disk("root", DiskContents::Changes),
            disk("data", DiskContents::Unchanged),
        ],
    }
}

/// Returns the files `state` and `changed-pages` of this snapshot. All pages have changed.
fn first_files() -> (Vec<u8>, Vec<u8>) {
    let mut pages = PageSet::new(3);
    (0..3).for_each(|page| pages.insert(page));
    let changed_pages = pages.to_bytes();
    let mut state = Vec::new();
    let machine = json!({ "registers": 7 });
    write_state(&mut state, &description(&changed_pages), &machine).unwrap();
    (state, changed_pages)
}

/// Returns a stream with this memory, and this content of the first disk.
fn stream(memory: &[u8], disk: &[u8]) -> Vec<u8> {
    let (state, changed_pages) = first_files();
    let mut stream = Vec::new();
    let mut writer = StreamWriter::new(&mut stream).unwrap();
    writer.write_file("state", &state).unwrap();
    writer.write_file("changed-pages", &changed_pages).unwrap();
    writer.begin_file("memory", MEMORY_BYTES).unwrap();
    writer.write_data(0, memory).unwrap();
    let disk_bytes = u64::try_from(disk.len()).unwrap();
    writer.begin_file("disk-root", disk_bytes).unwrap();
    writer.write_data(0, disk).unwrap();
    writer.begin_file("disk-data", 0).unwrap();
    writer.finish().unwrap();
    stream
}

/// Returns three pages, the second of which is zeros.
fn memory() -> Vec<u8> {
    [[7; 4096], [0; 4096], [9; 4096]].concat()
}

/// The path of a directory that does not exist yet, and its parent.
struct Directory(
    PathBuf,
    #[expect(dead_code, reason = "removes the files on drop")] TestDirectory,
);

impl Directory {
    fn new(name: &str) -> Self {
        let parent = TestDirectory::new(name);
        Self(parent.join("snapshot"), parent)
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.0.join(name)).unwrap()
    }
}

#[test]
fn a_received_directory_has_the_files_of_the_stream() {
    let directory = Directory::new("whole");
    let stream = stream(&memory(), b"disk");
    let received = receive_snapshot(&stream[..], &directory.0).unwrap();
    let (state, changed_pages) = first_files();
    assert_eq!(received, description(&changed_pages));
    assert_eq!(directory.read("state"), state);
    assert_eq!(directory.read("changed-pages"), changed_pages);
    assert!(directory.read("memory") == memory());
    assert_eq!(directory.read("disk-root"), b"disk");
    assert_eq!(directory.read("disk-data"), b"");
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 5);

    // A second stream does not change the directory.
    let error = receive_snapshot(&stream[..], &directory.0).unwrap_err();
    assert!(matches!(error, ReceiveError::File(_)), "{error}");
    assert_eq!(directory.read("state"), state);
}

#[test]
fn zeros_are_omitted() {
    let with_zeros = stream(&memory(), b"");
    let without = stream(&[7; 3 * 4096], b"");
    assert!(with_zeros.len() < without.len() - 4000);
    let text = String::from_utf8_lossy(&with_zeros);
    assert!(text.starts_with("{\"kiln_snapshot_stream\":1}\n{\"file\":{\"name\":\"state\","));
    assert!(text.contains("{\"file\":{\"name\":\"memory\",\"bytes\":12288}}\n"));
    assert!(text.contains("{\"data\":{\"position\":0,\"bytes\":4096}}\n"));
    assert!(text.contains("{\"data\":{\"position\":8192,\"bytes\":4096}}\n"));
}

#[test]
fn a_stream_is_recognised_by_its_first_line() {
    assert!(is_snapshot_stream(&stream(&memory(), b"disk")[..]));
    assert!(is_snapshot_stream(&b"{\"kiln_snapshot_stream\":2}\n"[..]));
    for other in [
        "",
        "{}\n",
        "{\"features\":[\"aes\"]}\n",
        "{\n  \"level\": \"x86-64-v3\"\n}\n",
    ] {
        assert!(!is_snapshot_stream(other.as_bytes()), "{other}");
    }
}

#[test]
fn an_incomplete_stream_leaves_no_directory() {
    let directory = Directory::new("incomplete");
    let stream = stream(&memory(), b"disk");
    // Truncate at every line ending, and at regular intervals.
    let ends = (0..stream.len()).filter(|end| end % 97 == 0 || stream[*end] == b'\n');
    for end in ends {
        receive_snapshot(&stream[..end], &directory.0).unwrap_err();
        assert!(!directory.0.exists(), "{end}");
    }
}

/// Returns the error for a modified stream.
fn error_with(change: impl FnOnce(String) -> String) -> StreamError {
    let stream = stream(&[b'm'; 3 * 4096], b"disk");
    let stream = change(String::from_utf8_lossy(&stream).into_owned());
    let directory = Directory::new("changed");
    match receive_snapshot(stream.as_bytes(), &directory.0).unwrap_err() {
        ReceiveError::Stream(error) => error,
        ReceiveError::File(error) => panic!("{error}"),
    }
}

/// Returns the error message for a stream in which `old` was replaced by `new`.
fn error_without(old: &str, new: &str) -> String {
    let error = error_with(|stream| {
        assert_eq!(stream.matches(old).count(), 1, "{old}");
        stream.replace(old, new)
    });
    error.to_string()
}

#[test]
fn a_modified_stream_is_rejected() {
    for (old, new, problem) in [
        (
            "kiln_snapshot_stream\":1",
            "kiln_snapshot_stream\":2",
            "format 2",
        ),
        (
            "{\"kiln_snapshot_stream\":1}",
            "{}",
            "not a snapshot stream",
        ),
        ("\"disk-root\"", "\"disk-toor\"", "unexpected file"),
        ("\"disk-root\"", "\"../x\"", "unexpected file"),
        (
            "\"memory\",\"bytes\":12288",
            "\"memory\",\"bytes\":16384",
            "wrong length",
        ),
        (
            "\"position\":0,\"bytes\":12288",
            "\"position\":1,\"bytes\":12288",
            "out of place",
        ),
        (
            "\"position\":0,\"bytes\":12288",
            "\"position\":18446744073709551615,\"bytes\":12288",
            "out of place",
        ),
        (
            "\"position\":0,\"bytes\":12288",
            "\"position\":0,\"bytes\":12287",
            "record",
        ),
        ("disk{\"file\"", "kids{\"file\"", "checksum"),
        (
            "{\"file\":{\"name\":\"disk-data\",\"bytes\":0}}\n",
            "",
            "checksum",
        ),
        ("{\"end\"", "{\"stop\"", "record"),
    ] {
        let error = error_without(old, new);
        assert!(error.contains(problem), "{old}: {error}");
    }
}

#[test]
fn a_stream_must_start_with_the_whole_state() {
    let length = first_files().0.len();
    let file = |name: &str, bytes: u64| format!(r#"{{"name":"{name}","bytes":{bytes}}}"#);
    let data = |position, bytes| format!(r#"{{"position":{position},"bytes":{bytes}}}"#);
    let bytes = u64::try_from(length).unwrap();
    for (old, new, problem) in [
        (file("state", bytes), file("other", bytes), "does not start"),
        (
            file("state", bytes),
            file("state", MAX_FILE_BYTES + 1),
            "does not start",
        ),
        (data(0, length), data(1, length), "has a gap"),
        (data(0, length), data(0, length + 1), "too long"),
        (data(0, length), data(0, 0), "too long"),
    ] {
        let error = error_without(&old, &new);
        assert!(error.contains(problem), "{new}: {error}");
    }
}

#[test]
fn a_stream_with_a_missing_file_is_rejected() {
    let (state, changed_pages) = first_files();
    let mut stream = Vec::new();
    let mut writer = StreamWriter::new(&mut stream).unwrap();
    writer.write_file("state", &state).unwrap();
    writer.write_file("changed-pages", &changed_pages).unwrap();
    writer.finish().unwrap();
    let directory = Directory::new("lacking");
    let error = receive_snapshot(&stream[..], &directory.0).unwrap_err();
    assert!(error.to_string().contains("a file is missing"), "{error}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn any_content_arrives_unchanged(
        pages in prop::collection::vec(prop_oneof![Just(0_u8), any::<u8>()], 3),
        disk in prop::collection::vec(prop_oneof![9 => Just(0_u8), 1 => any::<u8>()], 0..20_000),
    ) {
        let memory: Vec<u8> = pages.iter().flat_map(|byte| [*byte; 4096]).collect();
        let directory = Directory::new("any");
        receive_snapshot(&stream(&memory, &disk)[..], &directory.0).unwrap();
        prop_assert!(directory.read("memory") == memory);
        prop_assert!(directory.read("disk-root") == disk);
    }

    #[test]
    fn no_input_causes_a_panic(input in prop::collection::vec(any::<u8>(), 0..500)) {
        prop_assert!(SnapshotStream::open(&input[..]).is_err());
    }
}
