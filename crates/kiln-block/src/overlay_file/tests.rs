//! Tests of the syncs of a layer while a sync of an earlier session may be in flight.

use std::env;
use std::process;

use super::*;
use crate::WhenFull;
use crate::settling::settling;

/// The number of sectors of the disk.
const COUNT: u64 = 256;

/// Freezes an overlay after a session with a sync in flight. Returns whether the layer becomes
/// durable.
fn becomes_durable(name: &str, has_failed_sync: bool) -> bool {
    let name = format!("kiln-overlay-file-{name}-{}", process::id());
    let path = env::temp_dir().join(name);
    let file = OverlayFile::open(
        &path,
        PageCache::Used,
        COUNT,
        Layers::none(COUNT),
        WhenNew::Create,
    )
    .unwrap();
    let mut overlay = file.take().unwrap();
    overlay.insert(0..8);
    file.put_back(overlay, true);
    file.has_failed_sync
        .store(has_failed_sync, Ordering::Relaxed);
    let (sender, below) = settling().unwrap();
    let settler = file.freeze(sender).unwrap();
    // The process of the settler keeps the second descriptor.
    assert_eq!(settler.files().count(), 3);
    let is_durable = settler.run(WhenFull::Fail).is_ok();
    assert_eq!(below.wait(|| true).is_ok(), is_durable);
    fs::remove_file(&path).unwrap();
    is_durable
}

#[test]
fn a_settler_checks_a_sync_in_flight_with_a_second_descriptor() {
    assert!(becomes_durable("checked", false));
}

#[test]
fn a_layer_fails_if_both_descriptors_may_have_reported_an_error() {
    assert!(!becomes_durable("unknown", true));
}
