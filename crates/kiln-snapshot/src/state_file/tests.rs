//! Tests of valid, damaged and malicious state files.

use proptest::prelude::*;
use serde_json::{Value, json};

use super::*;
use crate::{DiskContents, SavedDisk, SnapshotId};

/// A state file in format 1. This text must never change, because the first line must remain
/// readable in all versions.
const FORMAT_1: &str = concat!(
    r#"{"kiln_snapshot":1,"id":"000102030405060708090a0b0c0d0e0f","#,
    r#""parent":"101112131415161718191a1b1c1d1e1f","kiln":"1.0.0","#,
    r#""architecture":"x86_64","created":"2026-12-22T09:00:00.000Z","#,
    r#""memory_bytes":536870912,"page_bytes":4096,"changed_pages_crc32":"cbf43926","#,
    r#""state_bytes":15,"state_crc32":"406322bd"}"#,
    "\n",
    r#"{"registers":7}"#,
    "\n",
);

/// A state file in format 4, whose first line ends with its checksum. This text must never change.
const FORMAT_4: &str = concat!(
    r#"{"kiln_snapshot":4,"id":"000102030405060708090a0b0c0d0e0f","#,
    r#""parent":"101112131415161718191a1b1c1d1e1f","kiln":"1.1.0","#,
    r#""architecture":"x86_64","created":"2027-01-01T09:00:00.000Z","#,
    r#""memory_bytes":536870912,"page_bytes":4096,"changed_pages_crc32":"cbf43926","#,
    r#""disks":[{"id":"disk0","contents":"full"}],"#,
    r#""state_bytes":15,"state_crc32":"406322bd","description_crc32":"e87c4b48"}"#,
    "\n",
    r#"{"registers":7}"#,
    "\n",
);

fn description() -> Description {
    Description {
        id: SnapshotId::from_random([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]),
        parent: Some(SnapshotId::from_random([
            16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
        ])),
        kiln: "1.0.0".to_owned(),
        architecture: "x86_64".to_owned(),
        created: "2026-12-22T09:00:00.000Z".to_owned(),
        memory_bytes: 512 << 20,
        page_bytes: 4096,
        changed_pages_crc32: Some(Checksum::of(b"123456789")),
        disks: Vec::new(),
    }
}

fn read(file: &str) -> Result<(Description, Value), ReadError> {
    read_state(file.as_bytes())
}

/// Returns a state file with this format number, whose first line has a valid checksum.
fn of_format(number: &str) -> String {
    let file = FORMAT_1.replace(
        "{\"kiln_snapshot\":1,",
        &format!("{{\"kiln_snapshot\":{number},"),
    );
    let (header, state) = file.split_once('\n').unwrap();
    let header = with_checksum(header.as_bytes().to_vec());
    format!("{}\n{state}", String::from_utf8(header).unwrap())
}

/// Returns the error message for an invalid file.
fn error(file: &str) -> String {
    read(file).unwrap_err().to_string()
}

#[test]
fn a_written_state_can_be_read() {
    let mut file = Vec::new();
    let state = json!({ "registers": 7 });
    write_state(&mut file, &description(), &state).unwrap();
    // Only the format version and the checksum differ from format 1.
    let expected = of_format(&NEWEST.to_string());
    assert_eq!(String::from_utf8(file).unwrap(), expected);
    assert_eq!(read(FORMAT_1).unwrap(), (description(), state));
}

#[test]
fn the_first_line_of_format_4_ends_with_its_checksum() {
    let (description, _) = read(FORMAT_4).unwrap();
    let (line, _) = FORMAT_4.split_once('\n').unwrap();
    for index in 0..line.len() {
        for bit in 0..8 {
            let mut changed = FORMAT_4.as_bytes().to_vec();
            changed[index] ^= 1 << bit;
            // An ancestor of a restored snapshot is read only up to here.
            if let Ok(read) = read_description(&changed[..]) {
                // The digits of the checksum can be in upper case.
                assert!(changed.eq_ignore_ascii_case(FORMAT_4.as_bytes()));
                assert_eq!(read, description, "bit {bit} of byte {index}");
            }
        }
    }
}

#[test]
fn a_description_without_its_checksum_is_damaged() {
    let (line, state) = FORMAT_4.split_once('\n').unwrap();
    let (header, _) = split_checksum(line.as_bytes()).unwrap();
    let header = str::from_utf8(header).unwrap();
    let without = format!("{header}}}\n{state}");
    let code = |file: &str| read(file).unwrap_err().code();
    assert_eq!(code(&without), ErrorCode::SnapshotDamaged);
    assert!(error(&without).ends_with("the description has no valid checksum"));
    // Earlier formats have no checksum.
    read(&without.replace("\"kiln_snapshot\":4", "\"kiln_snapshot\":3")).unwrap();
    let other = FORMAT_4.replace("\"kiln_snapshot\":4", "\"kiln_snapshot\":3");
    assert!(error(&other).ends_with("the checksum of the description does not match"));
}

#[test]
fn the_description_of_a_vm_with_many_disks_has_room() {
    let disks = |count: usize| Description {
        disks: (0..count)
            .map(|number| SavedDisk {
                id: format!("{number:0>63}"),
                contents: DiskContents::Unchanged,
            })
            .collect(),
        ..description()
    };
    let mut file = Vec::new();
    // A PCI bus has 32 slots.
    write_state(&mut file, &disks(32), &()).unwrap();
    assert_eq!(read_description(&file[..]).unwrap(), disks(32));
    // No release could read a longer line.
    let refused = write_state(&mut Vec::new(), &disks(60), &()).unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("exceeds the limit of 4096 bytes")
    );
}

#[test]
fn a_truncated_file_is_rejected() {
    for length in 0..FORMAT_1.len() {
        read(&FORMAT_1[..length]).unwrap_err();
    }
    read(&format!("{FORMAT_1}\n")).unwrap_err();
    assert_eq!(
        error(""),
        "the snapshot is incomplete or damaged: the state file is empty"
    );
}

#[test]
fn a_modified_state_is_detected() {
    let changed = FORMAT_1.replace(":7}", ":8}");
    assert!(error(&changed).ends_with("the checksum of the state does not match"));
}

#[test]
fn snapshots_of_other_versions_are_identified() {
    let with_later_field =
        |format: &str| of_format(&format!("{format},\"later\":{{\"field\":[]}}"));
    let newer = with_later_field("99");
    assert_eq!(
        error(&newer),
        format!(
            "the snapshot of Kiln 1.0.0 has format 99, but this version supports only formats up to \
             {NEWEST}"
        )
    );
    assert_eq!(read_description(newer.as_bytes()).unwrap(), description());
    assert!(error(&with_later_field("0")).ends_with("supports only formats from 1"));
    read(&with_later_field("1")).unwrap();
}

#[test]
fn inconsistent_metadata_is_rejected() {
    for (field, other) in [
        ("\"page_bytes\":4096", "\"page_bytes\":4095"),
        ("\"page_bytes\":4096", "\"page_bytes\":2048"),
        ("\"page_bytes\":4096", "\"page_bytes\":0"),
        ("\"memory_bytes\":536870912", "\"memory_bytes\":536870913"),
        ("\"memory_bytes\":536870912", "\"memory_bytes\":0"),
        (",\"changed_pages_crc32\":\"cbf43926\"", ""),
        ("\"parent\":\"10", "\"no_parent\":\"10"),
        (
            "101112131415161718191a1b1c1d1e1f",
            "000102030405060708090a0b0c0d0e0f",
        ),
    ] {
        assert!(FORMAT_1.contains(field), "{field}");
        let error = error(&FORMAT_1.replace(field, other));
        assert!(
            error.starts_with("the snapshot state is invalid: "),
            "{error}"
        );
    }
    let mut description = description();
    description.parent = None;
    write_state(&mut Vec::new(), &description, &()).unwrap_err();
}

#[test]
fn the_metadata_lists_the_disks() {
    let disk = |id: &str, contents| SavedDisk {
        id: id.to_owned(),
        contents,
    };
    let of = |disks: &[SavedDisk]| Description {
        disks: disks.to_vec(),
        ..description()
    };
    let several = of(&[
        disk("disk0", DiskContents::Full),
        disk("data", DiskContents::Changes),
        disk("state", DiskContents::Unchanged),
    ]);
    let mut file = Vec::new();
    write_state(&mut file, &several, &json!({ "registers": 7 })).unwrap();
    let file = String::from_utf8(file).unwrap();
    // This text must never change, like the rest of the line.
    let field = concat!(
        r#""changed_pages_crc32":"cbf43926","disks":[{"id":"disk0","contents":"full"},"#,
        r#"{"id":"data","contents":"changes"},{"id":"state","contents":"unchanged"}],"#,
    );
    assert!(file.contains(field), "{file}");
    assert_eq!(read(&file).unwrap().0, several);
    let changes = Some(DiskContents::Changes);
    assert_eq!(several.contents_of_disk("data"), changes);
    assert_eq!(several.contents_of_disk("disk1"), None);
    assert!(SavedDisk::is_file_name(&SavedDisk::file_name("data")));
    for other in ["data", "disk-", "disk-../state"] {
        assert!(!SavedDisk::is_file_name(other), "{other}");
    }

    let full = Description {
        parent: None,
        changed_pages_crc32: None,
        ..of(&[disk("disk0", DiskContents::Changes)])
    };
    let twice = disk("disk0", DiskContents::Full);
    let too_long = "x".repeat(201);
    for wrong in [
        full,
        of(&[twice.clone(), twice]),
        of(&[disk("", DiskContents::Full)]),
        of(&[disk("../state", DiskContents::Full)]),
        of(&[disk(&too_long, DiskContents::Full)]),
    ] {
        write_state(&mut Vec::new(), &wrong, &()).unwrap_err();
    }
}

#[test]
fn a_file_cannot_cause_a_large_allocation() {
    let huge = FORMAT_1.replace("\"state_bytes\":15", "\"state_bytes\":18446744073709551615");
    assert!(error(&huge).ends_with("the size of the state exceeds the limit"));
    let long = format!("{{\"kiln_snapshot\":{}", " ".repeat(1 << 20));
    assert!(error(&long).ends_with("the first line is not terminated"));
}

proptest! {
    #[test]
    fn arbitrary_bytes_do_not_cause_a_panic(bytes in prop::collection::vec(any::<u8>(), 0..300)) {
        let _ = read_state::<Value>(&bytes[..]);
    }

    /// The file consists of zeros before the state is written. A crash can prevent the write of any
    /// of its sectors.
    #[test]
    fn a_crash_during_the_write_of_the_state_is_detected(
        values in prop::collection::vec(any::<u64>(), 1..200),
        written in prop::collection::vec(any::<bool>(), 16),
    ) {
        let mut file = Vec::new();
        write_state(&mut file, &description(), &json!({ "registers": values })).unwrap();
        let sectors = file.chunks_mut(512);
        let is_whole = written[..sectors.len()].iter().all(|is_written| *is_written);
        for (sector, is_written) in sectors.zip(written) {
            if !is_written {
                sector.fill(0);
            }
        }
        prop_assert_eq!(read_state::<Value>(&file[..]).is_ok(), is_whole);
    }

    #[test]
    fn every_changed_byte_in_the_state_is_detected(
        position in 0_usize..15,
        change in 1_u8..=255,
    ) {
        let mut file = FORMAT_1.as_bytes().to_vec();
        let start = FORMAT_1.find('\n').unwrap() + 1;
        file[start + position] ^= change;
        prop_assert!(read_state::<Value>(&file[..]).is_err());
    }
}

#[test]
fn a_file_that_cannot_be_read_is_not_called_incomplete() {
    struct Unreadable;
    impl Read for Unreadable {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Err(ErrorKind::PermissionDenied.into())
        }
    }
    let (header, _) = FORMAT_1.split_once('\n').unwrap();
    let header = format!("{header}\n");
    assert!(!is_complete_state(header.as_bytes()).unwrap());
    let error = is_complete_state(header.as_bytes().chain(Unreadable)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
}

#[test]
fn a_state_file_is_complete_with_its_last_byte() {
    let is_complete = |file: &str| is_complete_state(file.as_bytes()).unwrap();
    assert!(is_complete(FORMAT_1));
    for length in 0..FORMAT_1.len() {
        assert!(!is_complete(&FORMAT_1[..length]), "{length}");
        // The size of the file was set before.
        let zeros = "\0".repeat(FORMAT_1.len() - length);
        let file = format!("{}{zeros}", &FORMAT_1[..length]);
        assert!(!is_complete(&file), "{length}");
    }
    // A newer version of Kiln wrote this file.
    assert!(is_complete(&of_format("9999")));
    let huge = FORMAT_1.replace(
        "\"state_bytes\":15,",
        "\"state_bytes\":18446744073709551615,",
    );
    assert!(!is_complete(&huge));
}
