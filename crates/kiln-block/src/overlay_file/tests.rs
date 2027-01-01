//! Tests of the syncs of a layer while a sync of an earlier session may be in flight.

use std::env;
use std::mem;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process;

use super::*;
use crate::settling::{Settler, settling};
use crate::{WhenFull, write_copies};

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
fn becomes_durable(name: &str, has_lost_data: bool, change: impl FnOnce(&mut Settler)) -> bool {
    let (file, path) = create(name);
    let mut overlay = file.take().unwrap();
    overlay.insert(0..8);
    file.put_back(overlay, true);
    file.has_lost_data.store(has_lost_data, Ordering::Relaxed);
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
        file.write_known(|| true).unwrap_err();
        assert!(!is_usable(&file));
        fs::remove_file(&path).unwrap();
    }
}

/// The copy may have read the old content of the storage in place of a lost write.
#[test]
fn a_copy_fails_if_the_storage_loses_data_before_its_end() {
    for is_lost in [false, true] {
        let (file, path) = create("lost-during-copy");
        let mut overlay = file.take().unwrap();
        overlay.insert(0..8);
        file.put_back(overlay, false);
        let lose = |_| {
            file.has_lost_data.store(is_lost, Ordering::Relaxed);
            true
        };
        let copy = || file.copy(Vec::new(), 0, SnapshotBasis::ListedLayers);

        let in_files = copy().unwrap();
        let target = File::create_new(path.with_extension("copy")).unwrap();
        let written = write_copies(&[(&in_files, &target)], lose);
        assert_eq!(written.is_err(), is_lost);
        fs::remove_file(path.with_extension("copy")).unwrap();

        file.has_lost_data.store(false, Ordering::Relaxed);
        let in_stream = copy().unwrap().read(lose, |_, _| Ok(()));
        assert_eq!(in_stream.is_err(), is_lost);

        file.has_lost_data.store(false, Ordering::Relaxed);
        let mut transfer = file.begin_transfer(Vec::new(), 0).unwrap();
        let migrated = transfer.begin_pass().read(lose, |_, _| Ok(()));
        assert_eq!(migrated.is_err(), is_lost);
        fs::remove_file(&path).unwrap();
    }
}

/// A removal or a stop of the VM would otherwise report no error.
#[test]
fn an_overlay_with_lost_data_is_behind_until_the_disk_is_opened_again() {
    let (file, path) = create("behind");
    file.with_state(|overlay| overlay.insert(0..8)).unwrap();
    assert!(file.is_behind());
    file.write_known(|| true).unwrap();
    assert!(!file.is_behind());
    // The guest overwrites the same sectors, so the map does not change.
    file.with_state(record_failed_sync).unwrap();
    assert!(file.is_behind());
    file.write_known(|| true).unwrap_err();
    fs::remove_file(&path).unwrap();
}
