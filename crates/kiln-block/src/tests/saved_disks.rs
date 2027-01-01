//! Tests of disks in snapshots.

use std::ops::ControlFlow;
use std::path::Path;

use super::clearing::clear;
use super::overlays::{COUNT, read_all, write};
use super::temporary_overlays::{Directory, content_with, start, start_temporary};
use super::*;

impl Image {
    /// Opens the disk with the files of snapshots and a new temporary overlay.
    fn restore(&self, directory: &Directory, saved: &[PathBuf]) -> Disk {
        let disk = self.open(ImageAccess::ReadOnly).unwrap();
        let saved: Vec<_> = saved.iter().cloned().map(LayerFile::from).collect();
        let disk = disk.with_new_overlay(directory.new_overlay(), &[], &saved);
        disk.unwrap()
    }
}

/// Saves the disk of a running guest, and returns the scope of the copy. Checks that the stream has
/// the same content.
pub(super) fn save(guest: &mut Guest, path: &Path, basis: SnapshotBasis) -> SavedPart {
    let queues = guest.stop();
    let copy = guest.device.disk_copy(basis).unwrap();
    let mut counted = 0;
    let written = write_copies(&[(&copy, &File::create_new(path).unwrap())], |size| {
        counted += size;
        true
    });
    assert!(written.unwrap().is_continue());
    // The progress of a snapshot ends at 100 %.
    assert_eq!(copy.size(), counted);
    let mut streamed = vec![0; usize::try_from(copy.file_size()).unwrap()];
    let mut end = 0;
    let read = copy.read(
        |_| true,
        |position, data| {
            assert!(position >= end);
            end = position + u64::try_from(data.len()).unwrap();
            let start = usize::try_from(position).unwrap();
            streamed[start..][..data.len()].copy_from_slice(data);
            Ok(())
        },
    );
    assert_eq!(read.unwrap(), ControlFlow::Continue(()));
    assert!(streamed == fs::read(path).unwrap());
    let _ = guest
        .device
        .replace_changes(Some(copy.changes_afterwards()));
    guest.resume(queues);
    copy.part()
}

#[test]
fn a_restored_disk_contains_the_writes_of_the_guest() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let mut guest = start_temporary(&image, &directory, FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    write(&mut guest, 2, 0xaa);
    let [first, second, third] = ["first", "second", "third"].map(|name| directory.file(name));
    let part = save(&mut guest, &first, SnapshotBasis::ListedLayers);
    assert_eq!(part, SavedPart::Full);
    write(&mut guest, 3, 0xaa);
    let part = save(&mut guest, &second, SnapshotBasis::LastSnapshot);
    assert_eq!(part, SavedPart::Changes);
    let part = save(&mut guest, &third, SnapshotBasis::LastSnapshot);
    assert_eq!(part, SavedPart::Nothing);
    assert_eq!(fs::metadata(&third).unwrap().len(), 0);
    // Later writes are not in any of the files.
    write(&mut guest, 1, 0xbb);

    let chain = [first.clone(), second];
    let of_first = image.restore(&directory, &chain[..1]);
    let of_second = image.restore(&directory, &chain);
    // Several disks can share the files, and are independent of each other.
    of_second.count_changes_since_restore();
    let mut of_first = start(of_first, FEATURE_FLUSH);
    let mut of_second = start(of_second, FEATURE_FLUSH);
    assert!(read_all(&mut of_first) == content_with(&[1, 2], 0xaa));
    assert!(read_all(&mut of_second) == content_with(&[1, 2, 3], 0xaa));
    write(&mut of_first, 9, 0xaa);
    write(&mut of_second, 5, 0xaa);
    assert!(read_all(&mut of_second) == content_with(&[1, 2, 3, 5], 0xaa));

    // A restored disk can be saved incrementally or in full.
    let [fourth, alone] = ["fourth", "alone"].map(|name| directory.file(name));
    let part = save(&mut of_second, &fourth, SnapshotBasis::LastSnapshot);
    assert_eq!(part, SavedPart::Changes);
    let part = save(&mut of_second, &alone, SnapshotBasis::ListedLayers);
    assert_eq!(part, SavedPart::Full);
    let [first, second] = chain;
    for saved in [vec![first, second, fourth], vec![alone]] {
        let mut restored = start(image.restore(&directory, &saved), FEATURE_FLUSH);
        assert!(read_all(&mut restored) == content_with(&[1, 2, 3, 5], 0xaa));
    }
}

/// A stream contains at most 1 MiB in each part.
#[test]
fn a_stream_contains_long_runs_of_sectors() {
    const SIZE: u64 = 3 << 19;

    let image = Image::new();
    let directory = Directory::new(&image);
    let disk = image.open(ImageAccess::ReadOnly).unwrap();
    let disk = disk.with_min_size(ByteSize::from_mib(4)).unwrap();
    let disk = disk.with_new_overlay(directory.new_overlay(), &[], &[]);
    let mut guest = start(disk.unwrap(), FEATURE_FLUSH);
    let numbers = (0..u32::try_from(SIZE / 4).unwrap()).flat_map(u32::to_le_bytes);
    let data: Vec<_> = numbers.collect();
    guest.write(DATA + 0x1000, &data);
    assert_eq!(ask(&mut guest, WRITE, 8, SIZE, 0), (DONE, 1));
    let path = directory.file("saved");
    save(&mut guest, &path, SnapshotBasis::ListedLayers);
    let saved = fs::read(&path).unwrap();
    assert!(
        saved
            .windows(data.len())
            .step_by(SECTOR)
            .any(|part| part == data)
    );
}

#[test]
fn an_incremental_snapshot_contains_discarded_sectors() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let mut guest = start_temporary(&image, &directory, FEATURE_FLUSH);
    for sector in 1..=3 {
        write(&mut guest, sector, 0xaa);
    }
    let chain = ["first", "second"].map(|name| directory.file(name));
    save(&mut guest, &chain[0], SnapshotBasis::ListedLayers);
    // The overlay contains only two of these sectors.
    assert_eq!(clear(&mut guest, DISCARD, 2, 3, 0), DONE);
    let part = save(&mut guest, &chain[1], SnapshotBasis::LastSnapshot);
    assert_eq!(part, SavedPart::Changes);
    let mut expected = content_with(&[1], 0xaa);
    expected[2 * SECTOR..4 * SECTOR].fill(0);
    let mut restored = start(image.restore(&directory, &chain), FEATURE_FLUSH);
    assert!(read_all(&mut guest) == expected);
    assert!(read_all(&mut restored) == expected);
}

#[test]
fn a_snapshot_contains_the_size_of_the_disk() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let mut guest = start_temporary(&image, &directory, FEATURE_FLUSH);
    let [first, second, third] = ["first", "second", "third"].map(|name| directory.file(name));
    save(&mut guest, &first, SnapshotBasis::ListedLayers);
    guest.device.resize(ByteSize::from_kib(256)).unwrap();
    // The guest has not written to the disk since its growth.
    let part = save(&mut guest, &second, SnapshotBasis::LastSnapshot);
    assert_eq!(part, SavedPart::Changes);
    let part = save(&mut guest, &third, SnapshotBasis::LastSnapshot);
    assert_eq!(part, SavedPart::Nothing);
    write(&mut guest, 511, 0xaa);
    fs::remove_file(&third).unwrap();
    let part = save(&mut guest, &third, SnapshotBasis::LastSnapshot);
    assert_eq!(part, SavedPart::Changes);

    let chain = [first, second, third];
    assert_eq!(image.restore(&directory, &chain[..1]).sector_count(), COUNT);
    let restored = image.restore(&directory, &chain[..2]);
    assert_eq!(restored.sector_count(), 2 * COUNT);
    let mut restored = start(image.restore(&directory, &chain), FEATURE_FLUSH);
    assert_eq!(ask(&mut restored, READ, 510, 0, 1024), (DONE, 1025));
    let content = restored.read(DATA + 0x1000, 2 * SECTOR);
    assert_eq!((content[0], content[SECTOR]), (0, 0xaa));
}

#[test]
fn a_snapshot_chain_continues_after_a_fork() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let mut guest = start_temporary(&image, &directory, FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let [first, second] = ["first", "second"].map(|name| directory.file(name));
    save(&mut guest, &first, SnapshotBasis::ListedLayers);
    write(&mut guest, 2, 0xaa);
    let queues = guest.stop();
    let frozen = guest.device.freeze_overlay(directory.new_overlay());
    assert!(matches!(frozen, Ok(FreezeOutcome::Frozen { .. })));
    // There is no snapshot of the child, so its copy is a full one.
    let child = guest.device.share_disk(Some(directory.new_overlay()));
    let child = Block::new(
        vec![Arc::new(Worker::start("test").unwrap())],
        child.unwrap(),
        IoMethod::IoUring,
        rings(),
        RateLimits::default(),
    );
    let copy = child.unwrap().disk_copy(SnapshotBasis::LastSnapshot);
    assert_eq!(copy.unwrap().part(), SavedPart::Full);
    guest.resume(queues);
    write(&mut guest, 3, 0xaa);
    // The changes are partly in the layer and partly in the overlay.
    let part = save(&mut guest, &second, SnapshotBasis::LastSnapshot);
    assert_eq!(part, SavedPart::Changes);
    let mut restored = start(image.restore(&directory, &[first, second]), FEATURE_FLUSH);
    assert!(read_all(&mut restored) == content_with(&[1, 2, 3], 0xaa));
}

#[test]
fn a_disk_with_a_persistent_overlay_can_be_saved_and_restored() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let saved = directory.file("saved");
    save(&mut guest, &saved, SnapshotBasis::ListedLayers);

    let restore = |overlay: &Path| {
        let disk = image.open(ImageAccess::ReadOnly).unwrap();
        disk.with_unwritten_overlay(overlay, &[saved.clone().into()], |_| Ok(()))
    };
    let new = directory.file("restored");
    // A failed first attempt leaves an empty overlay.
    drop(restore(&new).unwrap());
    let mut restored = start(restore(&new).unwrap(), FEATURE_FLUSH);
    write(&mut restored, 2, 0xaa);
    assert_eq!(ask(&mut restored, FLUSH, 0, 0, 0), (DONE, 1));
    drop(restored);
    // The VM can start again with its overlay, but no other VM can be restored with it.
    drop(guest);
    for overlay in [&new, &image.overlay()] {
        let refused = restore(overlay).unwrap_err();
        assert!(matches!(refused, DiskError::OverlayNotNew), "{refused}");
    }
    let disk = image.open(ImageAccess::ReadOnly).unwrap();
    let disk = disk.with_overlay(&new, &[saved.clone().into()], WhenNew::Refuse);
    let mut again = start(disk.unwrap(), FEATURE_FLUSH);
    assert!(read_all(&mut again) == content_with(&[1, 2], 0xaa));

    let itself = Image::new().open(ImageAccess::ReadWrite).unwrap();
    let refused = itself.copy(SnapshotBasis::ListedLayers).unwrap_err();
    assert!(matches!(refused, DiskError::NotShareable), "{refused}");
}

#[test]
fn an_unwanted_copy_stops_immediately() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let mut guest = start_temporary(&image, &directory, FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let queues = guest.stop();
    let copy = guest.device.disk_copy(SnapshotBasis::ListedLayers).unwrap();
    let path = directory.file("unwanted");
    let written = write_copies(&[(&copy, &File::create_new(&path).unwrap())], |_| false);
    assert!(written.unwrap().is_break());
    assert_eq!(fs::metadata(&path).unwrap().len(), 0);
    guest.resume(queues);
}

#[test]
fn a_copy_can_be_aborted_between_the_overlay_and_a_layer() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let mut guest = start_temporary(&image, &directory, FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let queues = guest.stop();
    let frozen = guest.device.freeze_overlay(directory.new_overlay());
    assert!(matches!(frozen, Ok(FreezeOutcome::Frozen { .. })));
    guest.resume(queues);
    write(&mut guest, 3, 0xaa);

    let queues = guest.stop();
    let copy = guest.device.disk_copy(SnapshotBasis::ListedLayers).unwrap();
    guest.device.guard_copy(copy.guard());
    guest.resume(queues);
    let one_step = || {
        let mut step_count = 0;
        move |_| {
            step_count += 1;
            step_count <= 1
        }
    };
    let path = directory.file("aborted");
    let file = File::create_new(&path).unwrap();
    let written = write_copies(&[(&copy, &file)], one_step());
    assert!(written.unwrap().is_break());
    // The sector of the overlay is copied, so its writes no longer wait.
    write(&mut guest, 3, 0xbb);
    let read = copy.read(one_step(), |_, _| Ok(()));
    assert!(read.unwrap().is_break());
    drop(copy);
    write(&mut guest, 1, 0xbb);

    // No disk can use the incomplete file.
    let disk = image.open(ImageAccess::ReadOnly).unwrap();
    let refused = disk.with_new_overlay(directory.new_overlay(), &[], &[path.into()]);
    refused.unwrap_err();
}
