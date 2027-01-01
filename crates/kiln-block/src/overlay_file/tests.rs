//! Tests of the syncs of a layer while a sync of an earlier session may be in flight.

use std::env;
use std::mem;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process;

use super::*;
use crate::WhenFull;
use crate::settling::{Settler, settling};

/// The number of sectors of the disk.
const COUNT: u64 = 256;

/// Creates an overlay without layers. Returns also its path.
fn create(name: &str) -> (OverlayFile, PathBuf) {
    let name = format!("kiln-overlay-file-{name}-{}", process::id());
    let path = env::temp_dir().join(name);
    let layers = Layers::none(COUNT);
    let file = OverlayFile::open(&path, PageCache::Used, COUNT, layers, WhenNew::Create);
    (file.unwrap(), path)
}

/// Returns a file that the kernel cannot sync: a pipe.
fn unsyncable() -> Arc<File> {
    let (pipe, _) = io::pipe().unwrap();
    Arc::new(File::from(OwnedFd::from(pipe)))
}

/// Freezes an overlay after a session with a sync in flight, and runs the settler after `change`.
/// Returns whether the layer becomes durable.
fn becomes_durable(name: &str, has_failed_sync: bool, change: impl FnOnce(&mut Settler)) -> bool {
    let (file, path) = create(name);
    let mut overlay = file.take().unwrap();
    overlay.insert(0..8);
    file.put_back(overlay, true);
    file.has_failed_sync
        .store(has_failed_sync, Ordering::Relaxed);
    let (sender, below) = settling().unwrap();
    let mut settler = file.freeze(sender).unwrap();
    // The process of the settler keeps the second descriptor.
    assert_eq!(settler.files().count(), 3);
    change(&mut settler);
    let is_durable = settler.run(WhenFull::Fail).is_ok();
    assert_eq!(below.wait(|| true).is_ok(), is_durable);
    fs::remove_file(&path).unwrap();
    is_durable
}

#[test]
fn a_settler_checks_a_sync_in_flight_with_a_second_descriptor() {
    assert!(becomes_durable("checked", false, |_| ()));
    // The sync in flight has consumed the error of the first descriptor.
    let fail = |settler: &mut Settler| settler.checked = Some(unsyncable());
    assert!(!becomes_durable("unchecked", false, fail));
}

#[test]
fn a_layer_fails_if_both_descriptors_may_have_reported_an_error() {
    assert!(!becomes_durable("unknown", true, |_| ()));
}

/// The kernel reports an error of the storage only once for each descriptor.
#[test]
fn a_disk_stays_unusable_for_copies_after_a_failed_sync() {
    for is_ahead in [false, true] {
        let (mut file, path) = create("failed");
        let is_usable = |file: &OverlayFile| {
            let copy = file.copy(Vec::new(), 0, SnapshotBasis::ListedLayers);
            let transfer = file.begin_transfer(Vec::new(), 0);
            let results = [file.check_syncs().is_ok(), copy.is_ok(), transfer.is_ok()];
            assert!(
                results.iter().all(|is_ok| *is_ok == results[0]),
                "{results:?}"
            );
            results[0]
        };
        assert!(is_usable(&file));

        let storage = mem::replace(&mut file.file.readable, unsyncable());
        let synced = if is_ahead {
            file.write_ahead(&mut JointSync::default(), &mut || ())
        } else {
            file.write_known(|| true)
        };
        synced.unwrap_err();
        file.file.readable = storage;
        file.write_known(|| true).unwrap();
        assert!(!is_usable(&file));
        fs::remove_file(&path).unwrap();
    }
}
