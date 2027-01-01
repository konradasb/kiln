//! Tests of overlays that the host cannot write.

use std::os::fd::AsRawFd;

use kiln_overlay::{CommitOutcome, Step, StepOutcome};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};

use super::overlays::{read_all, write};
use super::temporary_overlays::content_with;
use super::*;

/// A guest whose overlay is in memory.
struct OverlaidGuest {
    guest: Guest,
    /// The file of the overlay.
    file: File,
    /// The base of the disk, which must outlive the guest.
    image: Image,
}

impl OverlaidGuest {
    fn start(method: IoMethod) -> Self {
        let image = Image::with_method(method);
        let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING;
        let file = File::from(memfd_create(c"overlay", flags).unwrap());
        let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        let writable = File::options().read(true).write(true).open(&path);
        let readable = File::open(&path).unwrap();
        let location = OverlayLocation::File(image.overlay());
        let overlay = NewOverlay::from_files(location, writable.unwrap(), readable).unwrap();
        let disk = image.open(ImageAccess::ReadOnly).unwrap();
        let disk = disk.with_new_overlay(overlay, &[], &[]).unwrap();
        let worker = Arc::new(Worker::start("test").unwrap());
        let block = Block::new(vec![worker], disk, method, rings(), RateLimits::default());
        Self {
            guest: Guest::start(block.unwrap(), FEATURE_FLUSH),
            file,
            image,
        }
    }

    /// Makes all later writes of the host to the overlay fail.
    fn seal(&self) {
        fcntl_add_seals(&self.file, SealFlags::WRITE).unwrap();
    }

    /// Attempts to write a sector, and returns the status.
    fn try_to_write(&mut self, sector: u64) -> u8 {
        self.guest.write(DATA + 0x1000, &[0xbb; SECTOR]);
        ask(&mut self.guest, WRITE, sector, 512, 0).0
    }
}

#[test]
fn a_failed_write_changes_nothing() {
    for method in METHODS {
        let mut overlaid = OverlaidGuest::start(*method);
        write(&mut overlaid.guest, 1, 0xaa);
        assert_eq!(ask(&mut overlaid.guest, FLUSH, 0, 0, 0), (DONE, 1));
        overlaid.seal();
        // The overlay contains only the first of these sectors.
        for sector in [1, 2] {
            assert_eq!(overlaid.try_to_write(sector), FAILED, "{method:?}");
        }
        assert_eq!(overlaid.guest.device.activity().failures, 2);
        assert!(read_all(&mut overlaid.guest) == content_with(&[1], 0xaa));
    }
}

#[test]
fn a_flush_fails_if_the_map_cannot_be_written() {
    for method in METHODS {
        let mut overlaid = OverlaidGuest::start(*method);
        write(&mut overlaid.guest, 1, 0xaa);
        overlaid.seal();
        // The second flush writes the map again.
        for _ in 0..2 {
            let answer = ask(&mut overlaid.guest, FLUSH, 0, 0, 0);
            assert_eq!(answer, (FAILED, 0), "{method:?}");
        }
        assert!(read_all(&mut overlaid.guest) == content_with(&[1], 0xaa));
        // The device still stops and continues.
        let queues = overlaid.guest.stop();
        overlaid.guest.resume(queues);
        assert_eq!(ask(&mut overlaid.guest, READ, 1, 0, 512), (DONE, 513));
    }
}

#[test]
fn a_failed_sync_is_known_when_the_device_is_at_rest() {
    let mut overlaid = OverlaidGuest::start(IoMethod::IoUring);
    write(&mut overlaid.guest, 1, 0xaa);
    let _queues = overlaid.guest.stop();
    let device = &overlaid.guest.device;
    device.check_syncs().unwrap();
    let failed = device
        .storage()
        .disk
        .overlay()
        .unwrap()
        .with_state(|overlay| {
            overlay.begin_commit().unwrap();
            assert!(matches!(overlay.next_step(), Some(Step::Sync)));
            overlay.end_step(StepOutcome::Failed)
        });
    assert_eq!(failed.unwrap(), Some(CommitOutcome::Failed));
    device.check_syncs().unwrap_err();
}

#[test]
fn a_snapshot_contains_the_sectors_of_a_failed_write() {
    let mut overlaid = OverlaidGuest::start(IoMethod::IoUring);
    write(&mut overlaid.guest, 1, 0xaa);
    let queues = overlaid.guest.stop();
    let device = &overlaid.guest.device;
    let first = device.disk_copy(SnapshotBasis::ListedLayers).unwrap();
    let path = overlaid.image.new_overlay("parent");
    let written = write_copies(&[(&first, &File::create_new(path).unwrap())], |_| true);
    assert!(written.unwrap().is_continue());
    let _ = device.replace_changes(Some(first.changes_afterwards()));
    overlaid.guest.resume(queues);

    // The host may have written a part of the sector, so the next snapshot must include it.
    overlaid.seal();
    assert_eq!(overlaid.try_to_write(1), FAILED);
    let queues = overlaid.guest.stop();
    let device = &overlaid.guest.device;
    let second = device.disk_copy(SnapshotBasis::LastSnapshot).unwrap();
    assert_eq!(second.part(), SavedPart::Changes);
    overlaid.guest.resume(queues);
}

#[test]
fn a_snapshot_contains_the_sectors_of_a_write_without_a_response() {
    for method in METHODS {
        let image = Image::with_method(*method);
        let mut guest = image.start_overlaid(FEATURE_FLUSH);
        write(&mut guest, 1, 0xaa);
        let queues = guest.stop();
        let first = guest.device.disk_copy(SnapshotBasis::ListedLayers).unwrap();
        let _ = guest
            .device
            .replace_changes(Some(first.changes_afterwards()));

        // The status of the first request is outside RAM, which breaks the device. The second
        // request is in flight at that time, and writes to sector 1.
        guest.write(DATA, &[0; 16]);
        let header = [WRITE.to_le_bytes(), [0; 4], [1, 0, 0, 0], [0; 4]].concat();
        guest.write(DATA + 0x100, &header);
        guest.write(DATA + 0x1000, &[0xbb; SECTOR]);
        let data = (DATA + 0x1000, 512);
        let outside = (Guest::RAM.as_u64(), 1);
        guest.ask(0, &[(DATA, 16)], &[(DATA + 0x2000, 512), outside]);
        guest.ask(0, &[(DATA + 0x100, 16), data], &[(DATA + 0xfff, 1)]);
        guest.resume(queues);
        guest.wait_until_broken();
        let _ = guest.stop();
        let second = guest.device.disk_copy(SnapshotBasis::LastSnapshot);
        assert_eq!(second.unwrap().part(), SavedPart::Changes, "{method:?}");
    }
}

#[test]
fn a_snapshot_contains_the_sectors_of_a_write_with_an_invalid_buffer() {
    for method in METHODS {
        let image = Image::with_method(*method);
        let mut guest = image.start_overlaid(FEATURE_FLUSH);
        write(&mut guest, 1, 0xaa);
        let queues = guest.stop();
        let first = guest.device.disk_copy(SnapshotBasis::ListedLayers).unwrap();
        let _ = guest
            .device
            .replace_changes(Some(first.changes_afterwards()));
        guest.resume(queues);

        // A worker writes the first 64 KiB before it detects that the rest is outside RAM.
        let header = [WRITE.to_le_bytes(), [0; 4], [1, 0, 0, 0], [0; 4]].concat();
        guest.write(DATA, &header);
        guest.write(DATA + 0x1000, &vec![0xbb; 0x1_0000]);
        let data = (DATA + 0x1000, 0x1_0000);
        let outside = (Guest::RAM.as_u64(), 512);
        guest.ask(0, &[(DATA, 16), data, outside], &[(DATA + 0xfff, 1)]);
        guest.wait_until_broken();
        let _ = guest.stop();
        let second = guest.device.disk_copy(SnapshotBasis::LastSnapshot);
        assert_eq!(second.unwrap().part(), SavedPart::Changes, "{method:?}");
    }
}
