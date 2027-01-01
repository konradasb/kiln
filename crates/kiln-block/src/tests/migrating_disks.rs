//! Tests of overlays that are copied to another host while the guest writes to them.

use std::ops::ControlFlow;

use kiln_overlay::{OverlayError, WhenNew};

use super::forks::settler_of;
use super::overlays::{COUNT, read_all, write};
use super::temporary_overlays::{Directory, content_with, start};
use super::*;

/// The size of a sector in bytes, like the sizes of a transfer.
const SECTOR_BYTES: u64 = 512;

/// A guest with an overlay, and the directory of the other host.
struct Migration {
    image: Image,
    directory: Directory,
    guest: Guest,
}

impl Migration {
    fn new() -> Self {
        let image = Image::new();
        Self {
            directory: Directory::new(&image),
            guest: image.start_overlaid(FEATURE_FLUSH),
            image,
        }
    }

    /// Returns the path of the copy.
    fn copy(&self) -> PathBuf {
        self.directory.file("copy")
    }

    /// Creates the copy. The other host has the same base.
    fn receive(&self) -> Result<ReceivedOverlayFile, DiskError> {
        let outline = self.guest.device.overlay_outline().unwrap();
        let disk = self.image.open(ImageAccess::ReadOnly).unwrap();
        disk.receive_overlay(&self.copy(), &[], &outline)
    }

    /// Opens the copy as the VM on the other host does.
    fn open_copy(&self) -> Result<Disk, DiskError> {
        let disk = self.image.open(ImageAccess::ReadOnly)?;
        disk.with_overlay(&self.copy(), &[], WhenNew::Refuse)
    }
}

/// Copies a pass, and returns its size in sectors.
fn send(pass: &DiskPass, received: &mut ReceivedOverlayFile) -> u64 {
    let outcome = pass.read(
        |_| true,
        |first, data| {
            let count = u64::try_from(data.len()).unwrap() / SECTOR_BYTES;
            received.write(first..first + count, data)
        },
    );
    assert!(outcome.unwrap().is_continue());
    pass.size() / SECTOR_BYTES
}

#[test]
fn a_copied_overlay_has_the_writes_during_the_copy() {
    let mut migration = Migration::new();
    write(&mut migration.guest, 1, 0xaa);
    write(&mut migration.guest, 2, 0xaa);
    let mut received = migration.receive().unwrap();
    // The driver uses the disk.
    let mut transfer = migration.guest.device.begin_transfer().unwrap();
    assert_eq!(send(&transfer.begin_pass(), &mut received), 2);
    write(&mut migration.guest, 2, 0xbb);
    write(&mut migration.guest, 200, 0xbb);
    transfer.note_written();
    assert_eq!(transfer.remaining(), 2 * SECTOR_BYTES);
    assert_eq!(send(&transfer.begin_pass(), &mut received), 2);
    received.commit().unwrap();

    // No VM can use the incomplete copy, even if it is unlocked.
    let refused = migration.open_copy().unwrap_err();
    assert!(
        matches!(
            refused,
            DiskError::Image(ImageError::InUse) | DiskError::Overlay(OverlayError::Incomplete)
        ),
        "{refused}"
    );

    write(&mut migration.guest, 3, 0xbb);
    let _queues = migration.guest.stop();
    transfer.note_written();
    migration.guest.device.check_syncs().unwrap();
    assert_eq!(send(&transfer.begin_pass(), &mut received), 1);
    received.complete().unwrap();
    let mut copy = start(migration.open_copy().unwrap(), FEATURE_FLUSH);
    received.keep();
    let mut expected = content_with(&[1], 0xaa);
    for sector in [2, 3, 200] {
        expected[sector * SECTOR..][..SECTOR].fill(0xbb);
    }
    assert!(read_all(&mut copy) == expected);
    // The copy is independent of the original.
    write(&mut copy, 1, 0xcc);
    assert_eq!(ask(&mut copy, FLUSH, 0, 0, 0), (DONE, 1));
    drop(copy);
    assert!(migration.copy().exists());
}

#[test]
fn a_running_disk_can_stop_and_continue_during_a_transfer() {
    let mut migration = Migration::new();
    let mut transfer = migration.guest.device.begin_transfer().unwrap();
    for sector in 0..20 {
        let queues = migration.guest.stop();
        let outline = migration.guest.device.overlay_outline().unwrap();
        assert_eq!(outline.sector_count, COUNT);
        migration.guest.resume(queues);
        write(&mut migration.guest, sector, 0xaa);
    }
    transfer.note_written();
    assert_eq!(transfer.remaining(), 20 * SECTOR_BYTES);
}

#[test]
fn a_layer_in_the_spec_must_exist_on_the_other_host() {
    let mut migration = Migration::new();
    write(&mut migration.guest, 1, 0xaa);
    write(&mut migration.guest, 2, 0xaa);
    let queues = migration.guest.stop();
    let above = migration.image.create_overlay("parent");
    let frozen = migration.guest.device.freeze_overlay(above).unwrap();
    settler_of(frozen).run(WhenFull::Fail).unwrap();
    migration.guest.resume(queues);
    write(&mut migration.guest, 2, 0xbb);

    let refused = migration.receive().unwrap_err();
    assert!(
        matches!(refused, DiskError::Overlay(OverlayError::OtherLayers)),
        "{refused}"
    );
    assert!(!migration.copy().exists());

    let layers = [migration.image.overlay().into()];
    let outline = migration.guest.device.overlay_outline().unwrap();
    let base = || migration.image.open(ImageAccess::ReadOnly).unwrap();
    let received = base().receive_overlay(&migration.copy(), &layers, &outline);
    let mut received = received.unwrap();
    let mut transfer = migration.guest.device.begin_transfer().unwrap();
    // The layer is not copied.
    assert_eq!(send(&transfer.begin_pass(), &mut received), 1);
    received.complete().unwrap();
    let copy = base().with_overlay(&migration.copy(), &layers, WhenNew::Refuse);
    let mut copy = start(copy.unwrap(), FEATURE_FLUSH);
    received.keep();
    let mut expected = content_with(&[1], 0xaa);
    expected[2 * SECTOR..][..SECTOR].fill(0xbb);
    assert!(read_all(&mut copy) == expected);
}

#[test]
fn a_copied_overlay_includes_the_layers_of_a_snapshot() {
    let mut migration = Migration::new();
    write(&mut migration.guest, 1, 0xaa);
    write(&mut migration.guest, 2, 0xaa);
    let _queues = migration.guest.stop();
    let saved = migration.directory.file("saved");
    let copy = migration
        .guest
        .device
        .disk_copy(SnapshotBasis::ListedLayers);
    let file = File::create_new(&saved).unwrap();
    let written = write_copies(&[(&copy.unwrap(), &file)], |_| true).unwrap();
    assert!(written.is_continue());

    // The restored VM reads the file of the snapshot, which is not in its spec.
    let overlay = migration.image.create_overlay("child");
    let base = migration.image.open(ImageAccess::ReadOnly).unwrap();
    let restored = base.with_new_overlay(overlay, &[], &[saved.into()]);
    migration.guest = start(restored.unwrap(), FEATURE_FLUSH);
    write(&mut migration.guest, 2, 0xbb);
    let mut received = migration.receive().unwrap();
    let mut transfer = migration.guest.device.begin_transfer().unwrap();
    assert_eq!(send(&transfer.begin_pass(), &mut received), 2);
    received.complete().unwrap();
    let mut copy = start(migration.open_copy().unwrap(), FEATURE_FLUSH);
    received.keep();
    let mut expected = content_with(&[1], 0xaa);
    expected[2 * SECTOR..][..SECTOR].fill(0xbb);
    assert!(read_all(&mut copy) == expected);
}

#[test]
fn a_stopped_pass_copies_nothing_more() {
    let mut migration = Migration::new();
    write(&mut migration.guest, 1, 0xaa);
    let mut transfer = migration.guest.device.begin_transfer().unwrap();
    let outcome = transfer.begin_pass().read(|_| false, |_, _| unreachable!());
    assert_eq!(outcome.unwrap(), ControlFlow::Break(()));
}

#[test]
fn zeros_from_the_other_host_hide_older_data() {
    let migration = Migration::new();
    let mut received = migration.receive().unwrap();
    received.write(1..2, &[0xaa; SECTOR]).unwrap();
    received.write(5..6, &[0xaa; SECTOR]).unwrap();
    // Sector 5 is zeros now, and sector 7 has never had other data in the copy.
    received.clear(5..6).unwrap();
    received.clear(7..8).unwrap();
    received.complete().unwrap();
    let mut copy = start(migration.open_copy().unwrap(), FEATURE_FLUSH);
    received.keep();
    let mut expected = content_with(&[1], 0xaa);
    for sector in [5, 7] {
        expected[sector * SECTOR..][..SECTOR].fill(0);
    }
    assert!(read_all(&mut copy) == expected);
}

#[test]
fn invalid_sectors_from_the_other_host_are_refused() {
    let migration = Migration::new();
    let mut received = migration.receive().unwrap();
    let too_far = COUNT..COUNT + 1;
    let last = u64::MAX - 1..u64::MAX;
    #[expect(
        clippy::reversed_empty_ranges,
        reason = "the other host can send anything"
    )]
    let reversed = 2..1;
    for part in [too_far, last, reversed, 1..1] {
        let written = received.write(part.clone(), &[0; SECTOR]);
        assert_eq!(written.unwrap_err().kind(), io::ErrorKind::InvalidData);
        let cleared = received.clear(part);
        assert_eq!(cleared.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
    for size in [0, SECTOR - 1, SECTOR + 1] {
        let written = received.write(0..1, &vec![0; size]);
        assert_eq!(written.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}

#[test]
fn a_migration_replaces_no_file() {
    let migration = Migration::new();
    fs::write(migration.copy(), "other data").unwrap();
    let refused = migration.receive().unwrap_err();
    assert!(matches!(refused, DiskError::OverlayExists(_)), "{refused}");
    assert_eq!(fs::read(migration.copy()).unwrap(), b"other data");
}

#[test]
fn a_failed_migration_leaves_no_file() {
    let migration = Migration::new();
    let mut received = migration.receive().unwrap();
    received.write(1..2, &[0xaa; SECTOR]).unwrap();
    drop(received);
    assert!(!migration.copy().exists());
    // The VM can also fail to start after the overlay is complete.
    let mut received = migration.receive().unwrap();
    received.complete().unwrap();
    drop(migration.open_copy().unwrap());
    // A crash of the host after the removal can restore the name.
    let restored = migration.copy().with_extension("restored");
    fs::hard_link(migration.copy(), &restored).unwrap();
    drop(received);
    assert!(!migration.copy().exists());
    fs::rename(&restored, migration.copy()).unwrap();
    migration.open_copy().unwrap_err();
}

#[test]
fn an_overlay_in_use_is_not_removed() {
    let migration = Migration::new();
    let mut received = migration.receive().unwrap();
    received.complete().unwrap();
    let other = migration.open_copy().unwrap();
    received.remove().unwrap_err();
    assert!(migration.copy().exists());
    drop(other);
    // The other VM can use the file again.
    migration.open_copy().unwrap();
}

#[test]
fn a_kept_overlay_remains_without_a_user() {
    let migration = Migration::new();
    let mut received = migration.receive().unwrap();
    received.complete().unwrap();
    received.keep();
    migration.open_copy().unwrap();
}

#[test]
fn a_commit_writes_the_map_of_an_incomplete_copy() {
    let migration = Migration::new();
    let mut received = migration.receive().unwrap();
    received.write(1..2, &[0xaa; SECTOR]).unwrap();
    // The last sector is as valid as the others.
    received.write(COUNT - 1..COUNT, &[0xaa; SECTOR]).unwrap();
    received.clear(COUNT - 2..COUNT - 1).unwrap();
    received.commit().unwrap();
    // See `docs/overlay-format.md`: bit `n % 8` of byte `n / 8` is for sector `n`.
    let mut map = [0; 32];
    let file = File::open(migration.copy()).unwrap();
    file.read_exact_at(&mut map, 4096).unwrap();
    let mut expected = [0; 32];
    (expected[0], expected[31]) = (0b10, 0b1100_0000);
    assert_eq!(map, expected);
}

#[test]
fn an_overlay_that_cannot_be_removed_is_unusable_and_reported() {
    let migration = Migration::new();
    let mut received = migration.receive().unwrap();
    received.complete().unwrap();
    // A directory in place of the file causes an error for every user, as the confinement of the
    // thread does.
    let (copy, moved) = (migration.copy(), migration.copy().with_extension("moved"));
    fs::rename(&copy, &moved).unwrap();
    fs::create_dir(&copy).unwrap();
    received.remove().unwrap_err();
    fs::remove_dir(&copy).unwrap();
    fs::rename(&moved, &copy).unwrap();
    migration.open_copy().unwrap_err();
}

#[test]
fn a_base_of_another_size_is_refused() {
    let migration = Migration::new();
    let mut outline = migration.guest.device.overlay_outline().unwrap();
    outline.base_sector_count -= 8;
    let disk = migration.image.open(ImageAccess::ReadOnly).unwrap();
    let refused = disk.receive_overlay(&migration.copy(), &[], &outline);
    let refused = refused.unwrap_err();
    assert!(
        matches!(refused, DiskError::Overlay(OverlayError::OtherDisk { .. })),
        "{refused}"
    );
    assert!(!migration.copy().exists());
}
