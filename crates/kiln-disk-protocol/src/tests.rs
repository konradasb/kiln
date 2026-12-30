//! Tests of the messages against their documentation, and of the division into pieces.

use proptest::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::*;

#[cfg(all(feature = "client", feature = "server", target_os = "linux"))]
mod greeting;

/// Checks that each example message in a section of the documentation is a message of this type.
/// Returns their names.
fn names_in<Message: DeserializeOwned + Serialize>(section: &str) -> Vec<String> {
    let examples = section.lines().filter(|line| line.starts_with("{\""));
    let names = examples.map(|example| {
        let shown: Value = serde_json::from_str(example).unwrap();
        let message: Message = serde_json::from_str(example).unwrap();
        assert_eq!(serde_json::to_value(&message).unwrap(), shown);
        shown.as_object().unwrap().keys().next().unwrap().clone()
    });
    names.collect()
}

#[test]
fn the_documentation_contains_every_message() {
    let page = include_str!("../../../docs/disk-server-protocol.md");
    let (_, page) = page.split_once("\n### From Kiln\n").unwrap();
    let (kiln, page) = page.split_once("\n### From the server\n").unwrap();
    let (server, both) = page.split_once("\n### From both\n").unwrap();
    assert_eq!(names_in::<KilnMessage>(kiln), ["hello", "want"]);
    let from_server = names_in::<ServerMessage>(server);
    assert_eq!(from_server, ["welcome", "ready", "unavailable"]);
    assert_eq!(names_in::<KilnMessage>(both), ["failed"]);
    assert_eq!(names_in::<ServerMessage>(both), ["failed"]);
}

#[test]
fn fields_can_be_added_but_not_messages() {
    let read = serde_json::from_str::<ServerMessage>;
    let ready = read(r#"{"ready":{"position":0,"size":4096,"source":"peer"}}"#).unwrap();
    let part = Part {
        position: 0,
        size: 4096,
    };
    assert_eq!(ready, ServerMessage::Ready(part));
    for wrong in [
        "",
        "{}",
        r#"{"welcome":{"version":1}}"#,
        r#"{"want":{"position":0,"size":4096}}"#,
        r#"{"ready":{"position":-1,"size":4096}}"#,
    ] {
        assert!(read(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn the_sizes_of_a_disk_and_its_pieces_are_limited() {
    use InvalidPieces::{Count, DiskSize, PieceSize};
    assert_eq!(Pieces::new(0, 4096), Err(DiskSize(0)));
    assert_eq!(Pieces::new(4095, 4096), Err(DiskSize(4095)));
    for size in [0, 512, 2048, 6144, 32 << 20] {
        assert_eq!(Pieces::new(1 << 30, size), Err(PieceSize(size)));
    }
    let most = 4096 << 26;
    assert_eq!(Pieces::new(most, 4096).unwrap().count(), 1 << 26);
    assert_eq!(Pieces::new(most + 512, 4096), Err(Count((1 << 26) + 1)));
}

#[test]
fn a_range_consists_of_whole_pieces() {
    let pieces = Pieces::new(3 * 4096 + 512, 4096).unwrap();
    let numbers = |position, size| pieces.numbers(Part { position, size });
    assert_eq!(numbers(4096, 8192), Some(1..3));
    assert_eq!(numbers(8192, 4096 + 512), Some(2..4));
    assert_eq!(numbers(0, pieces.disk_size()), Some(0..4));
    assert_eq!(numbers(8192, 8192), None);
    assert_eq!(numbers(4096, 0), None);
    assert_eq!(numbers(pieces.disk_size(), 0), None);
    assert_eq!(numbers(512, 4096), None);
    assert_eq!(numbers(0, 512), None);
    assert_eq!(numbers(u64::MAX, 4096), None);
    assert_eq!(numbers(1 << 40, 4096), None);
    let all = pieces.positions(&(0..1 << 52));
    assert_eq!(all, 0..pieces.disk_size());
}

proptest! {
    #[test]
    fn the_pieces_around_a_range_contain_it(
        sectors in 1_u64..1 << 20,
        shift in 12_u32..=24,
        start in any::<u64>(),
        size in 1_u64..1 << 30,
    ) {
        let pieces = Pieces::new(sectors * 512, 1 << shift).unwrap();
        let start = start % pieces.disk_size();
        let end = (start + size).min(pieces.disk_size());
        let around = pieces.around(&(start..end));
        prop_assert!(around.end <= pieces.count());
        let positions = pieces.positions(&around);
        prop_assert!(positions.start <= start && end <= positions.end);
        prop_assert!(start - positions.start < 1 << shift && positions.end - end < 1 << shift);
        prop_assert_eq!(pieces.numbers(pieces.part(&around)), Some(around));
    }
}
