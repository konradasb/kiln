//! Tests of disks that a VM shares with its children.

use std::sync::mpsc::{Receiver, channel};

use kiln_memory::JointSync;
use kiln_overlay::{MAX_LAYERS, OverlayError, WhenNew};

use super::overlays::{COUNT, read_all, write};
use crate::settling::settle_within;

use super::*;

/// The address of the header of a flush, separate from other requests.
const FLUSH_AT: u64 = DATA + 0x8_0000;

/// The time limit for a settler that waits for nothing.
const PATIENCE: Duration = Duration::from_secs(10);

/// Returns the initial content of the disk with other values in some sectors.
pub(super) fn content_with(changes: &[(usize, u8)]) -> Vec<u8> {
    let mut content = content();
    for (sector, value) in changes {
        content[sector * SECTOR..(sector + 1) * SECTOR].fill(*value);
    }
    content
}

pub(super) fn start(disk: Disk) -> Guest {
    let worker = Arc::new(Worker::start("test").unwrap());
    Guest::start(
        Block::new(
            vec![worker],
            disk,
            IoMethod::IoUring,
            rings(),
            RateLimits::default(),
        )
        .unwrap(),
        FEATURE_FLUSH,
    )
}

impl Image {
    /// Returns the path of a new overlay.
    pub(super) fn new_overlay(&self, name: &str) -> PathBuf {
        self.0.with_extension(name)
    }

    pub(super) fn create_overlay(&self, name: &str) -> NewOverlay {
        NewOverlay::create(&self.new_overlay(name)).unwrap()
    }

    /// Opens the disk with its first overlay as a layer.
    fn open_layered(&self, name: &str) -> Result<Disk, DiskError> {
        let base = self.open(ImageAccess::ReadOnly)?;
        base.with_overlay(
            &self.new_overlay(name),
            &[self.overlay().into()],
            WhenNew::Refuse,
        )
    }
}

#[test]
fn parent_and_child_write_to_separate_overlays() {
    let image = Image::new();
    let mut parent = image.start_overlaid(FEATURE_FLUSH);
    // The guest does not flush these writes.
    write(&mut parent, 1, 0xaa);
    write(&mut parent, 2, 0xaa);
    let queues = parent.stop();
    let new = image.create_overlay("parent");
    let settler = settler_of(parent.device.freeze_overlay(new).unwrap());
    let shared = parent
        .device
        .share_disk(Some(image.create_overlay("child")));
    let mut child = start(shared.unwrap());
    parent.resume(queues);

    write(&mut parent, 2, 0xbb);
    write(&mut parent, 3, 0xbb);
    write(&mut child, 1, 0xcc);
    write(&mut child, 4, 0xcc);
    let of_parent = content_with(&[(1, 0xaa), (2, 0xbb), (3, 0xbb)]);
    let of_child = content_with(&[(1, 0xcc), (2, 0xaa), (4, 0xcc)]);
    assert!(read_all(&mut parent) == of_parent);
    assert!(read_all(&mut child) == of_child);

    settler.run(WhenFull::Fail).unwrap();
    // The shared layer stays read-only, even after both VMs have ended.
    for guest in [&mut parent, &mut child] {
        assert_eq!(ask(guest, FLUSH, 0, 0, 0), (DONE, 1));
    }
    drop((parent, child));
    let base = image.open(ImageAccess::ReadOnly).unwrap();
    let refused = base.with_overlay(&image.overlay(), &[], WhenNew::Create);
    let refused = refused.unwrap_err();
    let expected = matches!(refused, DiskError::Overlay(OverlayError::Frozen));
    assert!(expected, "{refused}");
    let mut parent = start(image.open_layered("parent").unwrap());
    let mut child = start(image.open_layered("child").unwrap());
    assert!(read_all(&mut parent) == of_parent);
    assert!(read_all(&mut child) == of_child);
    assert!(fs::read(&image.0).unwrap() == content());
}

/// Freezes the overlay of a running guest.
fn freeze(guest: &mut Guest, new: NewOverlay) -> Settler {
    let queues = guest.stop();
    let outcome = guest.device.freeze_overlay(new).unwrap();
    guest.resume(queues);
    settler_of(outcome)
}

/// Returns the settler of a new layer.
pub(super) fn settler_of(outcome: FreezeOutcome) -> Settler {
    let FreezeOutcome::Frozen {
        settler: Some(settler),
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    *settler
}

/// Submits a flush without waiting for it.
pub(super) fn begin_flush(guest: &mut Guest) {
    let header = [FLUSH.to_le_bytes(), [0; 4], [0; 4], [0; 4]].concat();
    guest.write(FLUSH_AT, &header);
    guest.write(FLUSH_AT + 16, &[0xff]);
    guest.ask(0, &[(FLUSH_AT, 16)], &[(FLUSH_AT + 16, 1)]);
}

/// Returns the status of the flush.
pub(super) fn flushed(guest: &Guest) -> u8 {
    guest.read(FLUSH_AT + 16, 1)[0]
}

#[test]
fn only_a_flush_waits_for_the_layers_below() {
    let image = Image::new();
    let mut parent = image.start_overlaid(FEATURE_FLUSH);
    write(&mut parent, 1, 0xaa);
    let first = freeze(&mut parent, image.create_overlay("parent"));
    write(&mut parent, 2, 0xbb);
    let second = freeze(&mut parent, image.create_overlay("child"));
    begin_flush(&mut parent);
    // Other requests complete meanwhile.
    write(&mut parent, 3, 0xcc);
    assert!(read_all(&mut parent) == content_with(&[(1, 0xaa), (2, 0xbb), (3, 0xcc)]));
    assert_eq!(flushed(&parent), 0xff);

    // The second settler waits for the first, regardless of the order of their start.
    let second = thread::spawn(|| second.run(WhenFull::Fail));
    thread::sleep(Duration::from_millis(100));
    assert_eq!(flushed(&parent), 0xff);
    first.run(WhenFull::Fail).unwrap();
    second.join().unwrap().unwrap();
    assert_eq!(parent.answers(0, 1)[0].1, 1);
    assert_eq!(flushed(&parent), DONE);
}

/// Runs settlers in a thread. Returns the receiver of the number of errors.
fn settle_later(settlers: Vec<Settler>, limit_below: Duration) -> Receiver<usize> {
    let (sender, receiver) = channel();
    thread::spawn(move || {
        let mut count = 0;
        settle_within(limit_below, settlers, WhenFull::Wait, |_| count += 1);
        sender.send(count)
    });
    receiver
}

/// The first settler could wait for space without end, and the second one would keep it running.
#[test]
fn no_settler_waits_for_another_one_without_vms() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let first = freeze(&mut guest, image.create_overlay("second"));
    write(&mut guest, 2, 0xbb);
    let second = freeze(&mut guest, image.create_overlay("third"));
    let second = settle_later(vec![second], Duration::MAX);
    second.recv_timeout(Duration::from_millis(100)).unwrap_err();
    drop(guest);
    assert_eq!(second.recv_timeout(PATIENCE), Ok(0));
    first.run(WhenFull::Wait).unwrap();
}

#[test]
fn a_layer_that_waits_does_not_delay_another_disk() {
    let images = [Image::new(), Image::new()];
    let [mut waiting, mut other] = images.each_ref().map(|image| {
        let mut guest = image.start_overlaid(FEATURE_FLUSH);
        write(&mut guest, 1, 0xaa);
        guest
    });
    let below = freeze(&mut waiting, images[0].create_overlay("second"));
    write(&mut waiting, 2, 0xbb);
    let settlers = vec![
        freeze(&mut waiting, images[0].create_overlay("third")),
        freeze(&mut other, images[1].create_overlay("second")),
    ];
    let settlers = settle_later(settlers, Duration::MAX);
    begin_flush(&mut other);
    assert_eq!(other.answers(0, 1)[0].1, 1);
    assert_eq!(flushed(&other), DONE);
    settlers.try_recv().unwrap_err();
    below.run(WhenFull::Wait).unwrap();
    assert_eq!(settlers.recv_timeout(PATIENCE), Ok(0));
}

/// The VM does the work itself if it cannot create a process.
#[test]
fn the_wait_for_the_layer_below_can_be_limited() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let _first = freeze(&mut guest, image.create_overlay("second"));
    write(&mut guest, 2, 0xbb);
    let second = freeze(&mut guest, image.create_overlay("third"));
    let second = settle_later(vec![second], Duration::from_millis(100));
    assert_eq!(second.recv_timeout(PATIENCE), Ok(1));
}

#[test]
fn an_early_sync_waits_for_the_layer_below_until_it_is_cancelled() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let settler = freeze(&mut guest, image.create_overlay("parent"));
    write(&mut guest, 2, 0xbb);
    let writer = guest.device.disk_writer();
    let mut joint_sync = JointSync::default();
    let mut count = 0;
    let goes_on = || {
        count += 1;
        count < 3
    };
    writer.write_ahead(&mut joint_sync, goes_on).unwrap();
    assert_eq!(count, 3);

    settler.run(WhenFull::Fail).unwrap();
    writer.write_ahead(&mut joint_sync, || true).unwrap();
    // The guest continues, and its device still has to write the map.
    write(&mut guest, 3, 0xcc);
    let _queues = guest.stop();
    assert!(writer.has_changes());
    writer.write(|| true).unwrap();
    assert!(!writer.has_changes());
}

/// A snapshot of an overlay refers to the layers below.
#[test]
fn a_snapshot_can_wait_for_the_layers_below() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    guest.device.layer_writer().write(|| true).unwrap();
    write(&mut guest, 1, 0xaa);
    let settler = freeze(&mut guest, image.create_overlay("parent"));
    let layers = guest.device.layer_writer();
    let mut joint_sync = JointSync::default();
    // Both methods stop when the snapshot is cancelled.
    layers.write_ahead(&mut joint_sync, || false).unwrap();
    layers.write(|| false).unwrap();
    assert!(layers.has_changes());
    settler.run(WhenFull::Fail).unwrap();
    layers.write_ahead(&mut joint_sync, || true).unwrap();
    layers.write(|| true).unwrap();
    assert!(!layers.has_changes());

    write(&mut guest, 2, 0xbb);
    drop(freeze(&mut guest, image.create_overlay("child")));
    let layers = guest.device.layer_writer();
    layers.write_ahead(&mut joint_sync, || true).unwrap_err();
    layers.write(|| true).unwrap_err();
}

#[test]
fn a_flush_fails_if_the_layer_below_cannot_become_durable() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let settler = freeze(&mut guest, image.create_overlay("parent"));
    begin_flush(&mut guest);
    drop(settler);
    // The status byte of a failed request is not counted.
    assert_eq!(guest.answers(0, 1)[0].1, 0);
    assert_eq!(flushed(&guest), FAILED);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (FAILED, 0));
    assert_eq!(guest.device.activity().failures, 2);
    assert!(read_all(&mut guest) == content_with(&[(1, 0xaa)]));
}

#[test]
fn a_layer_with_an_interrupted_freeze_can_be_used_when_it_is_unlocked() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    write(&mut guest, 2, 0xaa);
    let settler = freeze(&mut guest, image.create_overlay("parent"));
    let refused = image.open_layered("parent").unwrap_err();
    let DiskError::Layer { source, .. } = &refused else {
        panic!("{refused}");
    };
    assert!(
        matches!(**source, DiskError::Image(ImageError::InUse)),
        "{refused}"
    );
    drop((settler, guest));
    // The data that was flushed before the fork is available.
    let mut guest = start(image.open_layered("parent").unwrap());
    assert!(read_all(&mut guest) == content_with(&[(1, 0xaa)]));
}

#[test]
fn an_empty_overlay_does_not_become_a_layer() {
    let image = Image::new();
    let mut parent = image.start_overlaid(FEATURE_FLUSH);
    let queues = parent.stop();
    let new = image.create_overlay("parent");
    let outcome = parent.device.freeze_overlay(new).unwrap();
    assert!(matches!(outcome, FreezeOutcome::Unchanged), "{outcome:?}");
    let shared = parent
        .device
        .share_disk(Some(image.create_overlay("child")));
    let mut child = start(shared.unwrap());
    parent.resume(queues);
    write(&mut child, 1, 0xcc);
    write(&mut parent, 2, 0xaa);
    assert!(read_all(&mut child) == content_with(&[(1, 0xcc)]));
    assert!(read_all(&mut parent) == content_with(&[(2, 0xaa)]));
    drop(parent);
    // The disk still has its first overlay.
    let mut parent = image.start_overlaid(FEATURE_FLUSH);
    assert!(read_all(&mut parent) == content_with(&[]));
}

#[test]
fn a_disk_continues_after_a_failed_freeze() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    let new_overlay = || {
        let path = image.new_overlay("parent");
        let _ = fs::remove_file(&path);
        NewOverlay::create(&path).unwrap()
    };
    for number in 0..u8::try_from(MAX_LAYERS).unwrap() {
        write(&mut guest, number.into(), 0xaa);
        let queues = guest.stop();
        let outcome = guest.device.freeze_overlay(new_overlay()).unwrap();
        guest.resume(queues);
        settler_of(outcome).run(WhenFull::Fail).unwrap();
    }
    write(&mut guest, 100, 0xaa);
    let queues = guest.stop();
    let refused = guest.device.freeze_overlay(new_overlay()).unwrap_err();
    let expected = matches!(refused, DiskError::Overlay(OverlayError::TooManyLayers));
    assert!(expected, "{refused}");
    // The current overlay is not frozen, so the disk cannot be shared.
    let refused = guest.device.share_disk(Some(new_overlay())).unwrap_err();
    assert!(matches!(refused, DiskError::NotShareable), "{refused}");
    guest.resume(queues);
    write(&mut guest, 101, 0xaa);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    let changed = (0..MAX_LAYERS)
        .chain([100, 101])
        .map(|sector| (sector, 0xaa));
    assert!(read_all(&mut guest) == content_with(&changed.collect::<Vec<_>>()));
}

#[test]
fn only_layers_outside_the_spec_are_unlisted() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let _queues = guest.stop();
    let new = image.create_overlay("second");
    let settler = settler_of(guest.device.freeze_overlay(new).unwrap());
    settler.run(WhenFull::Fail).unwrap();
    drop(guest);
    let counts = |disk: Disk| {
        let (listed_count, unlisted) = disk.unlisted_layer_files();
        (listed_count, unlisted.len())
    };
    assert_eq!(counts(image.open_layered("second").unwrap()), (1, 0));
    let layer = [LayerFile::from(image.overlay())];
    for (name, listed, saved, expected) in [
        ("third", &layer[..], &[][..], (1, 0)),
        ("fourth", &[], &layer, (0, 1)),
    ] {
        let base = image.open(ImageAccess::ReadOnly).unwrap();
        let disk = base.with_new_overlay(image.create_overlay(name), listed, saved);
        assert_eq!(counts(disk.unwrap()), expected);
    }
}

#[test]
fn a_writable_disk_without_an_overlay_cannot_be_shared() {
    let image = Image::new();
    let block = |access| {
        let worker = Arc::new(Worker::start("test").unwrap());
        Block::new(
            vec![worker],
            image.open(access).unwrap(),
            IoMethod::IoUring,
            rings(),
            RateLimits::default(),
        )
        .unwrap()
    };
    let refused = block(ImageAccess::ReadWrite).share_disk(None).unwrap_err();
    assert!(matches!(refused, DiskError::NotShareable), "{refused}");
    let new = image.create_overlay("parent");
    let refused = block(ImageAccess::ReadOnly)
        .freeze_overlay(new)
        .unwrap_err();
    assert!(matches!(refused, DiskError::NotShareable), "{refused}");
    block(ImageAccess::ReadOnly).share_disk(None).unwrap();
}

#[test]
fn a_merged_layer_replaces_the_original_layers() {
    let image = Image::new();
    let paths = ["parent", "child", "merged"].map(|name| image.new_overlay(name));
    let [second, top, merged] = &paths;
    let layers = [image.overlay(), second.clone()];
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    for (sector, value) in [(1, 0xaa), (2, 0xaa), (COUNT - 1, 0xaa)] {
        write(&mut guest, sector, value);
    }
    for (path, sector) in [(second, 2), (top, 3)] {
        let new = NewOverlay::create(path).unwrap();
        freeze(&mut guest, new).run(WhenFull::Fail).unwrap();
        write(&mut guest, sector, 0xbb);
    }
    // The VM with the original layers may still be running.
    merge_layers(&layers, merged, || true).unwrap();
    let expected = read_all(&mut guest);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    drop(guest);
    let open = |layers: &[PathBuf]| {
        let layers: Vec<_> = layers.iter().cloned().map(LayerFile::from).collect();
        let base = image.open(ImageAccess::ReadOnly).unwrap();
        base.with_overlay(top, &layers, WhenNew::Refuse)
    };
    let mut guest = start(open(std::slice::from_ref(merged)).unwrap());
    assert!(read_all(&mut guest) == expected);
    let changed = [(1, 0xaa), (2, 0xbb), (3, 0xbb), (SECTOR_COUNT - 1, 0xaa)];
    assert!(expected == content_with(&changed));
    drop(guest);

    // Layers in the middle can also be merged, but do not match without the layers below.
    let upper = image.new_overlay("upper");
    merge_layers(&layers[1..], &upper, || true).unwrap();
    drop(open(&[layers[0].clone(), upper.clone()]).unwrap());
    open(&[upper]).unwrap_err();

    // A merge neither replaces an existing file nor leaves an incomplete one.
    let before = fs::read(merged).unwrap();
    merge_layers(&layers, merged, || true).unwrap_err();
    assert!(fs::read(merged).unwrap() == before);
    fs::remove_file(merged).unwrap();
    let turned = [layers[1].clone(), layers[0].clone()];
    for wrong in [&[][..], &turned, std::slice::from_ref(&image.0)] {
        merge_layers(wrong, merged, || true).unwrap_err();
        assert!(!merged.exists());
    }
    merge_layers(&layers, merged, || false).unwrap_err();
    assert!(!merged.exists());
}

#[test]
fn a_merged_layer_replaces_the_lowest_layers_of_a_used_disk() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    for (value, name) in [(1, "second"), (2, "third"), (3, "fourth")] {
        write(&mut guest, 1, value);
        write(&mut guest, value.into(), value);
        freeze(&mut guest, image.create_overlay(name))
            .run(WhenFull::Fail)
            .unwrap();
    }
    write(&mut guest, 4, 4);
    let expected = content_with(&[(1, 3), (2, 2), (3, 3), (4, 4)]);
    let merged = image.new_overlay("merged");
    let lowest = [image.overlay(), image.new_overlay("second")];
    merge_layers(&lowest, &merged, || true).unwrap();

    let queues = guest.stop();
    let open = |path: &Path| File::open(path).unwrap();
    let refused = |count, file| guest.device.use_merged_layer(count, file).unwrap_err();
    // The file contains two layers.
    for count in [1, 3] {
        let error = refused(count, open(&merged));
        assert!(matches!(error, DiskError::Overlay(_)), "{count}: {error}");
    }
    for count in [0, 4] {
        let error = refused(count, open(&merged));
        let expected = matches!(error, DiskError::MergedLayerCount { existing: 3, .. });
        assert!(expected, "{count}: {error}");
    }
    let writable = fs::OpenOptions::new().read(true).write(true).open(&merged);
    let error = refused(2, writable.unwrap());
    assert!(matches!(error, DiskError::NotAPassedLayer), "{error}");
    guest.device.use_merged_layer(2, open(&merged)).unwrap();
    guest.resume(queues);

    assert!(read_all(&mut guest) == expected);
    write(&mut guest, 5, 5);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    // The disk still has the lock of its overlay.
    let listed = [merged, image.new_overlay("third")].map(LayerFile::from);
    let open = || {
        let base = image.open(ImageAccess::ReadOnly).unwrap();
        base.with_overlay(&image.new_overlay("fourth"), &listed, WhenNew::Refuse)
    };
    let error = open().unwrap_err();
    assert!(
        matches!(error, DiskError::Image(ImageError::InUse)),
        "{error}"
    );
    drop(guest);
    let mut guest = start(open().unwrap());
    let expected = content_with(&[(1, 3), (2, 2), (3, 3), (4, 4), (5, 5)]);
    assert!(read_all(&mut guest) == expected);
}

#[test]
fn an_overlay_in_use_is_not_a_layer() {
    let image = Image::new();
    let _guest = image.start_overlaid(FEATURE_FLUSH);
    let passed = LayerFile::Open {
        path: "/dev/fd/5".into(),
        file: Arc::new(File::open(image.overlay()).unwrap()),
    };
    for layer in [image.overlay().into(), passed] {
        let base = image.open(ImageAccess::ReadOnly).unwrap();
        let disk = base.with_overlay(&image.new_overlay("second"), &[layer], WhenNew::Create);
        let error = disk.unwrap_err();
        let DiskError::Layer { source, .. } = &error else {
            panic!("{error}");
        };
        let is_expected = matches!(**source, DiskError::Image(ImageError::InUse));
        assert!(is_expected, "{error}");
    }
}

#[test]
fn a_layer_can_be_an_open_file() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    freeze(&mut guest, image.create_overlay("second"))
        .run(WhenFull::Fail)
        .unwrap();
    write(&mut guest, 2, 0xbb);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    drop(guest);
    let open = |file: File| {
        let layer = LayerFile::Open {
            path: "/dev/fd/5".into(),
            file: Arc::new(file),
        };
        let base = image.open(ImageAccess::ReadOnly).unwrap();
        base.with_overlay(&image.new_overlay("second"), &[layer], WhenNew::Refuse)
    };
    let mut guest = start(open(File::open(image.overlay()).unwrap()).unwrap());
    assert!(read_all(&mut guest) == content_with(&[(1, 0xaa), (2, 0xbb)]));
    drop(guest);

    let mut options = fs::OpenOptions::new();
    let writable = options.read(true).write(true).open(image.overlay());
    for file in [writable.unwrap(), File::open("/dev/null").unwrap()] {
        let DiskError::Layer { path, source } = open(file).unwrap_err() else {
            panic!("the error does not name the layer");
        };
        assert_eq!(path, Path::new("/dev/fd/5"));
        assert!(matches!(*source, DiskError::NotAPassedLayer), "{source}");
    }
}

#[test]
fn an_error_names_the_layer_that_does_not_match() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    for (sector, name) in [(1, "second"), (2, "third")] {
        write(&mut guest, sector, 0xaa);
        let settler = freeze(&mut guest, image.create_overlay(name));
        settler.run(WhenFull::Fail).unwrap();
    }
    drop(guest);
    let [first, second] = [image.overlay(), image.new_overlay("second")];
    let refusal = |layers: [PathBuf; 2]| {
        let base = image.open(ImageAccess::ReadOnly).unwrap();
        let layers = layers.map(LayerFile::from);
        let disk = base.with_overlay(&image.new_overlay("third"), &layers, WhenNew::Refuse);
        let DiskError::Layer { path, .. } = disk.unwrap_err() else {
            panic!("the error does not name the layer");
        };
        path
    };
    assert_eq!(refusal([second.clone(), first.clone()]), second);
    // A copy that did not finish.
    let file = File::options().write(true).open(&second).unwrap();
    file.set_len(5000).unwrap();
    assert_eq!(refusal([first, second.clone()]), second);
}
