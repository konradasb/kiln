//! Tests of disk copies while the guest writes to the disk.

use std::slice;

use super::overlays::{read_all, write};
use super::temporary_overlays::{Directory, content_with, start, start_temporary};
use super::*;

/// The sectors that each guest writes before the copy.
const WRITTEN: [usize; 3] = [1, 2, 200];

/// A running guest with an incomplete copy of its disk.
struct Copied {
    image: Image,
    directory: Directory,
    guest: Guest,
    copy: DiskCopy,
    /// The changes before the copy.
    until_then: Option<ChangesSince>,
}

impl Copied {
    /// Starts a guest, makes a first snapshot in the file `first`, and begins a second one.
    fn new(written: &[usize]) -> Self {
        let image = Image::new();
        let directory = Directory::new(&image);
        let mut guest = start_temporary(&image, &directory, FEATURE_FLUSH);
        write(&mut guest, 100, 0xaa);
        let queues = guest.stop();
        let first = guest.device.disk_copy(SnapshotBasis::ListedLayers).unwrap();
        write_to(&first, &directory.file("first"));
        let _ = guest
            .device
            .replace_changes(Some(first.changes_afterwards()));
        guest.resume(queues);

        for sector in written {
            write(&mut guest, u64::try_from(*sector).unwrap(), 0xaa);
        }
        let queues = guest.stop();
        let copy = guest.device.disk_copy(SnapshotBasis::LastSnapshot).unwrap();
        let changes = Some(copy.changes_afterwards());
        let until_then = guest.device.replace_changes(changes);
        guest.device.guard_copy(copy.guard());
        guest.resume(queues);
        Self {
            image,
            directory,
            guest,
            copy,
            until_then,
        }
    }

    /// Returns the content of the disk of a VM that was restored from both snapshots.
    fn restored(&self, name: &str) -> Vec<u8> {
        let saved = ["first", name].map(|name| self.directory.file(name).into());
        let disk = self.image.open(ImageAccess::ReadOnly).unwrap();
        let disk = disk.with_new_overlay(self.directory.new_overlay(), &[], &saved);
        read_all(&mut start(disk.unwrap(), FEATURE_FLUSH))
    }

    /// Submits a write without waiting for it. No other request uses the same memory.
    fn submit_write(&mut self, sector: u64) {
        let address = DATA + 0xa000;
        let header = [WRITE.to_le_bytes(), [0; 4]].concat();
        let header = [header, sector.to_le_bytes().to_vec()].concat();
        self.guest.write(address, &header);
        self.guest.write(address + 0x100, &[0xbb; SECTOR]);
        let readable = [(address, 16), (address + 0x100, 512)];
        self.guest.ask(0, &readable, &[(address + 0xfff, 1)]);
    }
}

fn write_to(copy: &DiskCopy, path: &std::path::Path) {
    let file = File::create_new(path).unwrap();
    let written = write_copies(&[(copy, &file)], |_| true).unwrap();
    assert!(written.is_continue());
}

/// Returns the sectors that a snapshot contains.
fn expected(written: &[usize]) -> Vec<u8> {
    content_with(&[written, &[100]].concat(), 0xaa)
}

#[test]
fn only_writes_to_uncopied_sectors_wait() {
    let mut copied = Copied::new(&WRITTEN);
    copied.submit_write(2);
    // The first sector is in the first snapshot, and the guest has never written to the second.
    for sector in [100, 50] {
        write(&mut copied.guest, sector, 0xbb);
    }
    let mut read = expected(&WRITTEN);
    for sector in [100, 50] {
        read[sector * SECTOR..][..SECTOR].fill(0xbb);
    }
    assert!(read_all(&mut copied.guest) == read);

    write_to(&copied.copy, &copied.directory.file("second"));
    copied.guest.answers(0, 1);
    // No write waits after the end of the copy.
    write(&mut copied.guest, 1, 0xbb);
    for sector in [1, 2] {
        read[sector * SECTOR..][..SECTOR].fill(0xbb);
    }
    assert!(read_all(&mut copied.guest) == read);
    assert!(copied.restored("second") == expected(&WRITTEN));
}

#[test]
fn sectors_with_a_waiting_write_are_copied_first() {
    let all: Vec<_> = (0..SECTOR_COUNT).collect();
    let mut copied = Copied::new(&all);
    copied.submit_write(250);
    let file = File::create_new(copied.directory.file("second")).unwrap();
    // The device processes the write asynchronously.
    let deadline = Instant::now() + Duration::from_secs(10);
    while copied.copy.guard().next_urgent().is_none() {
        assert!(Instant::now() < deadline, "the write is not held");
        thread::sleep(Duration::from_millis(1));
    }
    let mut step_count = 0;
    let written = write_copies(&[(&copied.copy, &file)], |_| {
        step_count += 1;
        step_count <= 1
    });
    assert!(written.unwrap().is_break());
    copied.guest.answers(0, 1);
    let position = copied.copy.guard().next().unwrap();
    assert_eq!(position.start, 0, "the rest is not copied");
}

#[test]
fn a_snapshot_excludes_writes_during_the_copy() {
    let all: Vec<_> = (0..SECTOR_COUNT).collect();
    for round in 0..20 {
        let mut copied = Copied::new(&all);
        let file = File::create_new(copied.directory.file("second")).unwrap();
        thread::scope(|scope| {
            let copy = &copied.copy;
            let copying = scope.spawn(move || write_copies(&[(copy, &file)], |_| true));
            for number in 0..64 {
                let sector = (number * 37 + round) % 256;
                let guest = &mut copied.guest;
                write(guest, sector, 0xbb);
            }
            assert!(copying.join().unwrap().unwrap().is_continue());
        });
        assert!(copied.restored("second") == expected(&all), "round {round}");
    }
}

#[test]
fn no_write_waits_for_an_aborted_copy() {
    let mut copied = Copied::new(&WRITTEN);
    copied.submit_write(1);
    drop(copied.copy);
    copied.guest.answers(0, 1);
    write(&mut copied.guest, 2, 0xbb);
}

#[test]
fn a_device_stops_only_after_the_held_writes() {
    let mut copied = Copied::new(&WRITTEN);
    copied.submit_write(1);
    let path = copied.directory.file("second");
    thread::scope(|scope| {
        let copy = &copied.copy;
        scope.spawn(move || {
            thread::sleep(Duration::from_millis(50));
            write_to(copy, &path);
        });
        let queues = copied.guest.stop();
        copied.guest.resume(queues);
    });
    copied.guest.answers(0, 1);
    assert!(copied.restored("second") == expected(&WRITTEN));
}

#[test]
fn the_snapshot_after_a_failed_one_contains_all_changes() {
    let copied = Copied::new(&WRITTEN);
    let Copied {
        image,
        directory,
        mut guest,
        copy,
        until_then,
    } = copied;
    drop(copy);
    write(&mut guest, 3, 0xaa);
    let queues = guest.stop();
    guest.device.restore_changes(until_then);
    let copy = guest.device.disk_copy(SnapshotBasis::LastSnapshot).unwrap();
    assert_eq!(copy.part(), SavedPart::Changes);
    write_to(&copy, &directory.file("third"));
    guest.resume(queues);
    let saved = ["first", "third"].map(|name| directory.file(name).into());
    let disk = image.open(ImageAccess::ReadOnly).unwrap();
    let disk = disk.with_new_overlay(directory.new_overlay(), &[], &saved);
    let mut restored = start(disk.unwrap(), FEATURE_FLUSH);
    assert!(read_all(&mut restored) == expected(&[1, 2, 200, 3]));
    // The snapshot cannot be used without the first one.
    let disk = image.open(ImageAccess::ReadOnly).unwrap();
    let alone = slice::from_ref(&saved[1]);
    let refused = disk.with_new_overlay(directory.new_overlay(), &[], alone);
    refused.unwrap_err();
}

#[test]
fn the_snapshot_after_a_failed_one_without_the_disk_contains_all_data() {
    let copied = Copied::new(&WRITTEN);
    let mut guest = copied.guest;
    drop(copied.copy);
    // The failed snapshot omits the disk, so nothing tracks the changes since then.
    let queues = guest.stop();
    let _ = guest.device.replace_changes(None);
    guest.resume(queues);
    write(&mut guest, 3, 0xaa);
    let queues = guest.stop();
    guest.device.restore_changes(copied.until_then);
    let copy = guest.device.disk_copy(SnapshotBasis::LastSnapshot).unwrap();
    assert_eq!(copy.part(), SavedPart::Full);
    let saved = copied.directory.file("third");
    write_to(&copy, &saved);
    guest.resume(queues);
    let disk = copied.image.open(ImageAccess::ReadOnly).unwrap();
    let disk = disk.with_new_overlay(copied.directory.new_overlay(), &[], &[saved.into()]);
    let mut restored = start(disk.unwrap(), FEATURE_FLUSH);
    assert!(read_all(&mut restored) == expected(&[1, 2, 200, 3]));
}
