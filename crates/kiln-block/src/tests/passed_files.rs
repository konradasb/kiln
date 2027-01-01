//! Tests of disks in passed files.

use std::fs::OpenOptions;

use kiln_memory::JointSync;
use kiln_overlay::WhenNew;

use super::overlays::{read_all, write};
use super::*;
use crate::disk_writer::WrittenTo;

#[test]
fn the_access_mode_of_a_passed_file_is_checked() {
    let image = Image::new();
    let open = |options: &mut OpenOptions, access| {
        let file = options.open(&image.0).unwrap();
        Disk::from_file(file, access, "disk0", WhenInUse::Refuse)
    };
    let read = || {
        let mut options = OpenOptions::new();
        options.read(true);
        options
    };
    let both = |options: &mut OpenOptions| options.write(true).clone();
    for (mut options, access) in [
        (read(), ImageAccess::ReadWrite),
        (read().append(true).clone(), ImageAccess::ReadWrite),
        (
            OpenOptions::new().write(true).clone(),
            ImageAccess::ReadOnly,
        ),
    ] {
        let error = open(&mut options, access).unwrap_err();
        assert!(matches!(error, ImageError::WrongAccess), "{error}");
    }
    drop(open(&mut read(), ImageAccess::ReadOnly).unwrap());

    // The file is locked, like a file that Kiln has opened.
    let _disk = open(&mut both(&mut read()), ImageAccess::ReadWrite).unwrap();
    let error = image.open(ImageAccess::ReadWrite).unwrap_err();
    assert!(
        matches!(error, DiskError::Image(ImageError::InUse)),
        "{error}"
    );
}

/// Makes the next sync of a writer fail, as if the host had lost data.
fn lose_data(writer: &DiskWriter) {
    let WrittenTo::Disk(file) = &writer.0 else {
        panic!("the disk has an overlay");
    };
    let lost = file.sync_with(|_| Err(io::Error::from_raw_os_error(libc::EIO)));
    lost.unwrap_err();
}

#[test]
fn a_failed_sync_of_the_vmm_is_reported_until_the_disk_is_opened_again() {
    // The host reports lost data once for each open file. The guest shares only a passed one.
    for (is_passed, flushed) in [(false, DONE), (true, FAILED)] {
        for method in [IoMethod::IoUring, IoMethod::Synchronous] {
            let image = Image::new();
            let access = ImageAccess::ReadWrite;
            let disk = if is_passed {
                let file = File::options().read(true).write(true).open(&image.0);
                Disk::from_file(file.unwrap(), access, "disk0", WhenInUse::Refuse).unwrap()
            } else {
                image.open(access).unwrap()
            };
            let worker = Arc::new(Worker::start("test").unwrap());
            let block = Block::new(vec![worker], disk, method, rings(), RateLimits::default());
            let mut guest = Guest::start(block.unwrap(), FEATURE_FLUSH);
            assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0).0, DONE);
            guest.device.disk_writer().write(|| true).unwrap();

            lose_data(&guest.device.disk_writer());
            assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0).0, flushed);
            // A repeated snapshot or migration would lack the data.
            let writer = guest.device.disk_writer();
            writer.write(|| true).unwrap_err();
            let ahead = writer.write_ahead(&mut JointSync::default(), || true);
            ahead.unwrap_err();
        }
    }
}

#[test]
fn a_passed_file_of_the_wrong_type_is_refused() {
    let file = File::open("/dev/null").unwrap();
    let error = Disk::from_file(file, ImageAccess::ReadOnly, "disk0", WhenInUse::Wait).unwrap_err();
    assert!(!matches!(error, ImageError::WrongAccess), "{error}");
}

#[test]
fn a_passed_overlay_keeps_its_content_and_has_one_user() {
    let image = Image::new();
    let path = image.overlay();
    let passed = || {
        let mut options = OpenOptions::new();
        let options = options.read(true).write(true).create(true).truncate(false);
        let writable = options.open(&path).unwrap();
        let readable = File::open(&path).unwrap();
        PassedOverlay::from_files(OverlayLocation::File(path.clone()), writable, readable)
    };
    for is_new in [true, false] {
        let disk = image.open(ImageAccess::ReadOnly).unwrap();
        let disk = disk.with_passed_overlay(passed().unwrap()).unwrap();
        // The thread that adds a disk serves the clients too, and must not wait for the lock.
        // A busy host can delay any attempt, but not all of them.
        let is_immediate = |_| {
            let started = Instant::now();
            let error = passed().unwrap_err();
            assert!(
                matches!(error, DiskError::Image(ImageError::InUse)),
                "{error}"
            );
            started.elapsed() < Duration::from_millis(400)
        };
        assert!((0..10).any(is_immediate));

        let worker = Arc::new(Worker::start("test").unwrap());
        let block = Block::new(vec![worker], disk, image.1, rings(), RateLimits::default());
        let mut guest = Guest::start(block.unwrap(), FEATURE_FLUSH);
        if is_new {
            write(&mut guest, 3, 0xaa);
            assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
        }
        let mut expected = content();
        expected[3 * SECTOR..4 * SECTOR].fill(0xaa);
        assert!(read_all(&mut guest) == expected);
    }
    assert!(fs::read(&image.0).unwrap() == content());
}

/// The children of a fork receive the second descriptor, and must not be able to write to it.
#[test]
fn the_access_modes_of_a_passed_overlay_are_checked() {
    let image = Image::new();
    let path = image.overlay();
    fs::write(&path, "").unwrap();
    let both = || File::options().read(true).write(true).open(&path).unwrap();
    let read = || File::open(&path).unwrap();
    for (writable, readable) in [(both(), both()), (read(), read()), (read(), both())] {
        let location = OverlayLocation::File(path.clone());
        let error = NewOverlay::from_files(location, writable, readable).unwrap_err();
        assert!(matches!(error, DiskError::NotAPassedOverlay), "{error}");
    }
}

#[test]
fn an_overlay_with_content_is_not_a_new_one() {
    let image = Image::new();
    let path = image.overlay();
    let passed = || {
        let options = OpenOptions::new().read(true).write(true).clone();
        let writable = options.open(&path).unwrap();
        let location = OverlayLocation::File(path.clone());
        NewOverlay::from_files(location, writable, File::open(&path).unwrap())
    };
    fs::write(&path, "content").unwrap();
    let error = passed().unwrap_err();
    assert!(matches!(error, DiskError::NotANewOverlay), "{error}");
    fs::write(&path, "").unwrap();
    passed().unwrap();
}

#[test]
fn the_files_of_a_disk_at_rest_can_be_unlocked_and_locked_again() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    let open = || {
        let disk = image.open(ImageAccess::ReadOnly).unwrap();
        disk.with_overlay(&image.overlay(), &[], WhenNew::Refuse)
    };
    let queues = guest.stop();
    guest.device.unlock_files().unwrap();
    let other = open().unwrap();
    let error = guest.device.lock_files_again().unwrap_err();
    assert!(
        matches!(error, DiskError::Image(ImageError::InUse)),
        "{error}"
    );
    drop(other);
    guest.device.lock_files_again().unwrap();
    let error = open().unwrap_err();
    assert!(
        matches!(error, DiskError::Image(ImageError::InUse)),
        "{error}"
    );
    guest.resume(queues);
    write(&mut guest, 2, 0xaa);
}
