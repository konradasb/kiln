//! Tests of the files of interrupted downloads.

use std::fs::FileTimes;
use std::os::unix::fs::symlink;
use std::slice;
use std::time::{Duration, SystemTime};

use super::*;
use crate::store::partial_layer::{MAX_AGE, MAX_KEPT_SIZE};

/// Opens the file of the layer with a content.
fn open(store: &TestStore, content: &str) -> PartialLayer {
    let digest = Digest::of(content.as_bytes());
    let mut layers = store.0.open_layers(iter::once(digest)).unwrap();
    layers.remove(&digest).unwrap()
}

/// Closes the file of a layer.
fn close(store: &TestStore, layer: PartialLayer, can_continue: bool) {
    let layers = iter::once(layer);
    store.0.close_layers(layers, can_continue).unwrap();
}

/// Returns a store whose directory exists.
fn store() -> TestStore {
    let store = TestStore::new();
    store.0.create_directory().unwrap();
    store
}

/// Interrupts the download of a layer after some bytes, at a time before now. Returns the name of
/// the file.
fn interrupt(store: &TestStore, content: &str, size: ByteSize, age: Duration) -> String {
    let layer = open(store, content);
    layer.file.set_len(size.as_u64()).unwrap();
    let time = SystemTime::now().checked_sub(age).unwrap();
    layer
        .file
        .set_times(FileTimes::new().set_modified(time))
        .unwrap();
    close(store, layer, true);
    format!("layer-{}", Digest::of(content.as_bytes())).replace(':', "-")
}

#[test]
fn an_interrupted_download_can_be_continued() {
    let store = store();
    let layer = open(&store, "one");
    assert_eq!(layer.size(), ByteSize::ZERO);
    (&layer.file).write_all(b"on").unwrap();
    close(&store, layer, true);
    // The import of another image does not remove the file.
    store.add("two", &["two"]).unwrap();
    let layer = open(&store, "one");
    assert_eq!(io::read_to_string(&layer.file).unwrap(), "on");
    close(&store, layer, false);
    assert_eq!(open(&store, "one").size(), ByteSize::ZERO);
}

/// A killed command does not close its files in an orderly way.
#[test]
fn the_file_of_a_killed_command_can_be_continued() {
    let store = store();
    let layer = open(&store, "one");
    (&layer.file).write_all(b"on").unwrap();
    drop(layer);
    assert_eq!(open(&store, "one").size(), ByteSize::from_bytes(2));
}

#[test]
fn a_child_process_does_not_keep_the_locks() {
    let store = store();
    let layer = open(&store, "one");
    (&layer.file).write_all(b"on").unwrap();
    // A new process has a copy of each open file until its program runs.
    let copy = layer.file.try_clone().unwrap();
    drop(layer);
    assert_eq!(open(&store, "one").size(), ByteSize::from_bytes(2));
    drop(copy);

    let image = store.add("two", &["two"]).unwrap();
    let lock = store.0.lock(&image).unwrap().unwrap();
    let copy = lock.disk.try_clone().unwrap();
    drop(lock);
    let nobody = |_: &Path| Ok::<_, StoreError>(None);
    store.0.remove("two", nobody).unwrap();
    drop(copy);
}

#[test]
fn an_empty_file_is_not_kept() {
    let store = store();
    let layer = open(&store, "one");
    close(&store, layer, true);
    assert_eq!(store.files(), [""; 0]);
    // This command was killed.
    drop(open(&store, "one"));
    drop(store.0.partial_file().unwrap());
    assert_eq!(store.files(), [""; 0]);
}

#[test]
fn two_commands_never_share_a_file() {
    let store = store();
    let first = open(&store, "one");
    let second = open(&store, "one");
    (&first.file).write_all(b"on").unwrap();
    (&second.file).write_all(b"wrong").unwrap();
    assert_eq!(first.size(), ByteSize::from_bytes(2));
    // The second command removes neither the file of the first one nor its name.
    close(&store, second, false);
    store.0.remove_interrupted_downloads().unwrap();
    close(&store, first, true);
    assert_eq!(open(&store, "one").size(), ByteSize::from_bytes(2));
}

#[test]
fn old_downloads_are_removed() {
    let store = store();
    let size = ByteSize::from_bytes(1);
    let recent = interrupt(&store, "one", size, MAX_AGE / 2);
    interrupt(&store, "two", size, MAX_AGE * 2);
    assert_eq!(store.files(), slice::from_ref(&recent));
    // A wrong clock does not keep a file forever.
    let future = SystemTime::now() + MAX_AGE * 2;
    let file = File::open(store.0.directory.join(&recent)).unwrap();
    file.set_times(FileTimes::new().set_modified(future))
        .unwrap();
    drop(file);
    drop(store.0.partial_file().unwrap());
    assert_eq!(store.files(), [""; 0]);
}

#[test]
fn the_oldest_downloads_are_removed_above_the_maximum_size() {
    let store = store();
    // The files are sparse.
    let size = ByteSize::from_bytes(MAX_KEPT_SIZE.as_u64() / 2);
    let age = |minutes| Duration::from_mins(minutes);
    let mut expected = vec![
        interrupt(&store, "one", size, age(1)),
        interrupt(&store, "two", size, age(2)),
    ];
    interrupt(&store, "three", size, age(3));
    expected.sort();
    assert_eq!(store.files(), expected);

    // A file in use is neither removed nor counted.
    let layer = open(&store, "two");
    let new = interrupt(&store, "four", size, age(0));
    assert!(store.files().contains(&new));
    assert_eq!(store.files().len(), 3);
    close(&store, layer, true);
    assert_eq!(store.files().len(), 2);
    store.0.remove_interrupted_downloads().unwrap();
    assert_eq!(store.files(), [""; 0]);
}

/// The user does not see these files, so the advice to free some storage would not lead to them.
#[test]
fn a_full_disk_ends_the_wait_for_a_later_download() {
    let store = store();
    let layer = interrupt(&store, "one", ByteSize::from_bytes(1), Duration::ZERO);
    let (_, image) = image("two");
    let fail = |error: fn() -> StoreError| {
        let result = store.0.add(&image, &[], &|| true, |_| Err(error()));
        result.unwrap_err();
    };
    fail(|| StoreError::Refused("the image is damaged".to_owned()));
    assert_eq!(store.files(), [layer]);
    fail(|| StoreError::NotWritten("the disk is full".to_owned()));
    assert_eq!(store.files(), [""; 0]);
}

#[test]
fn a_link_in_place_of_a_file_is_not_followed() {
    let store = store();
    let name = interrupt(&store, "one", ByteSize::from_bytes(1), Duration::ZERO);
    let path = store.0.directory.join(name);
    let target = store.0.directory.join("target");
    fs::remove_file(&path).unwrap();
    fs::write(&target, "content").unwrap();
    symlink(&target, &path).unwrap();
    let layer = open(&store, "one");
    assert_eq!(layer.size(), ByteSize::ZERO);
    close(&store, layer, false);
    assert_eq!(fs::read(&target).unwrap(), b"content");
}
