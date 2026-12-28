//! Tests of disks in passed files.

use std::fs::OpenOptions;

use super::overlays::{read_all, write};
use super::*;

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
        let started = Instant::now();
        let error = passed().unwrap_err();
        assert!(
            matches!(error, DiskError::Image(ImageError::InUse)),
            "{error}"
        );
        assert!(started.elapsed() < Duration::from_millis(400));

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
