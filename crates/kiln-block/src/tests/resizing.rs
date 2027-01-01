//! Tests of size changes while a driver uses the disk.

use kiln_overlay::WhenNew;

use super::*;

/// The size of the disk in bytes.
const SIZE: u64 = 256 * 512;

/// Requests a size in sectors.
fn resize(guest: &Guest, sector_count: u64) -> Result<(), DiskError> {
    guest
        .device
        .resize(ByteSize::from_bytes(sector_count * 512))
}

/// Returns the capacity in the configuration.
fn capacity(block: &Block) -> u64 {
    let mut bytes = [0; 8];
    block.read_configuration(0, &mut bytes);
    u64::from_le_bytes(bytes)
}

/// Truncates or extends the file.
fn set_length(image: &Image, size: u64) {
    let file = File::options().write(true).open(&image.0).unwrap();
    file.set_len(size).unwrap();
}

#[test]
fn a_larger_disk_extends_its_file() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    assert_eq!(ask(&mut guest, READ, 256, 0, 512), (FAILED, 0));
    resize(&guest, 512).unwrap();
    assert_eq!(capacity(&guest.device), 512);
    assert_eq!(guest.device.size(), ByteSize::from_kib(256));
    assert_eq!(fs::metadata(&image.0).unwrap().len(), 2 * SIZE);
    assert_eq!(ask(&mut guest, READ, 511, 0, 512), (DONE, 513));
    assert_eq!(guest.read(DATA + 0x1000, SECTOR), [0; SECTOR]);
    guest.write(DATA + 0x1000, &[0xaa; SECTOR]);
    assert_eq!(ask(&mut guest, WRITE, 511, 512, 0), (DONE, 1));
    assert_eq!(ask(&mut guest, READ, 512, 0, 512), (FAILED, 0));
    let written = fs::read(&image.0).unwrap();
    assert!(written.starts_with(&content()));
    assert!(written.ends_with(&[0xaa; SECTOR]));
}

#[test]
fn a_disk_becomes_smaller_only_after_its_file() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let error = resize(&guest, 128).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the file has a size of 128KiB, not 64KiB"
    );
    assert_eq!(capacity(&guest.device), 256);
    assert!(fs::read(&image.0).unwrap() == content());

    set_length(&image, SIZE / 2);
    // Until Kiln learns of the change, requests beyond the end of the file fail.
    assert_eq!(ask(&mut guest, READ, 200, 0, 512), (FAILED, 0));
    resize(&guest, 128).unwrap();
    assert_eq!(capacity(&guest.device), 128);
    assert_eq!(ask(&mut guest, READ, 127, 0, 512), (DONE, 513));
    assert_eq!(ask(&mut guest, WRITE, 128, 512, 0), (FAILED, 0));
    assert_eq!(fs::metadata(&image.0).unwrap().len(), SIZE / 2);
}

#[test]
fn a_read_only_disk_does_not_extend_its_file() {
    let image = Image::new();
    let guest = image.start(ImageAccess::ReadOnly, FEATURE_FLUSH);
    let error = resize(&guest, 512).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the file has a size of 128KiB, not 256KiB"
    );
    assert_eq!(fs::metadata(&image.0).unwrap().len(), SIZE);
    // Another process may have changed the size.
    set_length(&image, 2 * SIZE);
    resize(&guest, 512).unwrap();
    assert_eq!(capacity(&guest.device), 512);
}

#[test]
fn an_invalid_size_has_no_effect() {
    let image = Image::new();
    let guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    for bytes in [0, 511, SIZE + 1] {
        let refused = guest.device.resize(ByteSize::from_bytes(bytes));
        assert!(matches!(refused, Err(DiskError::NotWholeSectors(_))));
    }
    // No file can have this size.
    let refused = resize(&guest, u64::MAX / 512);
    assert!(matches!(refused, Err(DiskError::Grow(_))), "{refused:?}");
    assert_eq!(fs::metadata(&image.0).unwrap().len(), SIZE);
    assert_eq!(capacity(&guest.device), 256);
}

/// Opens the disk with an overlay and a minimum size in sectors.
fn open_overlaid(image: &Image, sector_count: u64) -> Result<Disk, DiskError> {
    let disk = image.open(ImageAccess::ReadOnly)?;
    let disk = disk.with_min_size(ByteSize::from_bytes(sector_count * 512))?;
    disk.with_overlay(&image.overlay(), &[], WhenNew::Create)
}

/// Starts a guest with a disk with an overlay.
fn start_overlaid(image: &Image, sector_count: u64) -> Guest {
    let worker = Arc::new(Worker::start("test").unwrap());
    let disk = open_overlaid(image, sector_count).unwrap();
    let block = Block::new(
        vec![worker],
        disk,
        IoMethod::IoUring,
        rings(),
        RateLimits::default(),
    )
    .unwrap();
    Guest::start(block, FEATURE_FLUSH)
}

/// Fills a sector with one byte value.
fn write(guest: &mut Guest, sector: u64, value: u8) {
    guest.write(DATA + 0x1000, &[value; SECTOR]);
    assert_eq!(ask(guest, WRITE, sector, 512, 0), (DONE, 1));
}

/// Returns the first byte of each of `count` sectors, from one read request.
fn read(guest: &mut Guest, sector: u64, count: usize) -> Vec<u8> {
    let size = count * SECTOR;
    guest.write(DATA + 0x1000, &vec![0xff; size]);
    let size = u64::try_from(size).unwrap();
    let expected = (DONE, u32::try_from(size + 1).unwrap());
    assert_eq!(ask(guest, READ, sector, 0, size), expected);
    let content = guest.read(DATA + 0x1000, count * SECTOR);
    let sectors = content.chunks(SECTOR);
    let first = sectors.map(|sector| {
        assert!(sector.iter().all(|byte| *byte == sector[0]));
        sector[0]
    });
    first.collect()
}

#[test]
fn a_disk_with_an_overlay_can_be_larger_than_its_image() {
    let image = Image::new();
    let mut guest = start_overlaid(&image, 512);
    assert_eq!(capacity(&guest.device), 512);
    // A single request alternates between the image, zeros and the overlay.
    write(&mut guest, 257, 0xaa);
    assert_eq!(read(&mut guest, 254, 5), [254, 255, 0, 0xaa, 0]);
    assert_eq!(read(&mut guest, 508, 4), [0; 4]);
    assert_eq!(ask(&mut guest, READ, 511, 0, 1024), (FAILED, 0));

    resize(&guest, 1024).unwrap();
    assert_eq!(capacity(&guest.device), 1024);
    write(&mut guest, 1023, 0xbb);
    assert_eq!(read(&mut guest, 1021, 3), [0, 0, 0xbb]);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    let refused = resize(&guest, 1023).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "a disk with an overlay cannot become smaller"
    );
    drop(guest);

    // The overlay keeps the size.
    let mut guest = start_overlaid(&image, 256);
    assert_eq!(guest.device.size(), ByteSize::from_kib(512));
    assert_eq!(read(&mut guest, 1021, 3), [0, 0, 0xbb]);
    drop(guest);
    // A larger minimum extends it.
    let mut guest = start_overlaid(&image, 2048);
    assert_eq!(read(&mut guest, 1022, 3), [0, 0xbb, 0]);
    assert!(fs::read(&image.0).unwrap() == content());
}

#[test]
fn a_large_read_beyond_the_image_takes_several_turns() {
    let image = Image::new();
    let mut guest = start_overlaid(&image, 1 << 16);
    write(&mut guest, 32_767, 0xaa);
    let header = [READ.to_le_bytes(), [0; 4], 256_u32.to_le_bytes(), [0; 4]];
    guest.write(DATA, &header.concat());
    guest.write(DATA + 0x1000, &vec![0xff; 1 << 20]);
    // The buffers are identical, so that a read of more than 4 MiB needs less memory.
    let mut writable = vec![(DATA + 0x1000, 1 << 20); 6];
    writable.push((DATA + 0xfff, 1));
    guest.ask(0, &[(DATA, 16)], &writable);
    assert_eq!(guest.answers(0, 1)[0].1, (6 << 20) + 1);
    assert_eq!(guest.read(DATA + 0xfff, 1), [DONE]);
    assert!(guest.read(DATA + 0x1000, 1 << 20) == vec![0; 1 << 20]);
}

#[test]
fn a_disk_with_an_overlay_is_never_smaller_than_its_image() {
    let image = Image::new();
    let refused = open_overlaid(&image, 255).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "a disk of 130560B is too small for the file of 128KiB"
    );
    let disk = image.open(ImageAccess::ReadOnly).unwrap();
    let refused = disk.with_min_size(ByteSize::from_bytes((1 << 20) + 1));
    assert!(matches!(refused, Err(DiskError::NotWholeSectors(_))));
}

#[test]
fn a_fork_after_a_resize_has_the_new_size() {
    let image = Image::new();
    let mut parent = start_overlaid(&image, 256);
    write(&mut parent, 1, 0xaa);
    let fork = |parent: &mut Guest, name: &str| {
        let create = |name| NewOverlay::create(&image.new_overlay(name)).unwrap();
        let queues = parent.stop();
        let outcome = parent.device.freeze_overlay(create(name)).unwrap();
        if let FreezeOutcome::Frozen { settler } = outcome {
            settler.unwrap().run(WhenFull::Fail).unwrap();
        }
        let child = parent.device.share_disk(Some(create("child"))).unwrap();
        parent.resume(queues);
        let _ = fs::remove_file(image.new_overlay("child"));
        let worker = Arc::new(Worker::start("test").unwrap());
        let block = Block::new(
            vec![worker],
            child,
            IoMethod::IoUring,
            rings(),
            RateLimits::default(),
        )
        .unwrap();
        Guest::start(block, FEATURE_FLUSH)
    };
    // The layers of the disk have different sizes.
    drop(fork(&mut parent, "parent"));
    resize(&parent, 512).unwrap();
    write(&mut parent, 500, 0xbb);
    let mut child = fork(&mut parent, "upper");
    resize(&parent, 600).unwrap();
    write(&mut parent, 599, 0xcc);
    // The overlay of the child is empty, but larger than its layers.
    resize(&child, 700).unwrap();
    let mut grandchild = fork(&mut child, "merged");
    assert_eq!(capacity(&grandchild.device), 700);
    for guest in [&mut parent, &mut child, &mut grandchild] {
        assert_eq!(read(guest, 0, 3), [0, 0xaa, 2]);
        assert_eq!(read(guest, 499, 3), [0, 0xbb, 0]);
        assert_eq!(read(guest, 254, 4), [254, 255, 0, 0]);
    }
    assert_eq!(read(&mut child, 598, 3), [0; 3]);
    write(&mut grandchild, 699, 0xdd);
    drop((child, grandchild));

    let layers = [image.overlay(), image.new_overlay("parent")];
    let merged = image.new_overlay("merged");
    let _ = fs::remove_file(&merged);
    merge_layers(&layers, &merged, || true).unwrap();
    assert_eq!(ask(&mut parent, FLUSH, 0, 0, 0), (DONE, 1));
    drop(parent);
    let base = image.open(ImageAccess::ReadOnly).unwrap();
    let disk = base.with_overlay(
        &image.new_overlay("upper"),
        &[merged.into()],
        WhenNew::Refuse,
    );
    let worker = Arc::new(Worker::start("test").unwrap());
    let block = Block::new(
        vec![worker],
        disk.unwrap(),
        IoMethod::IoUring,
        rings(),
        RateLimits::default(),
    )
    .unwrap();
    let mut guest = Guest::start(block, FEATURE_FLUSH);
    assert_eq!(capacity(&guest.device), 600);
    assert_eq!(read(&mut guest, 0, 3), [0, 0xaa, 2]);
    assert_eq!(read(&mut guest, 499, 3), [0, 0xbb, 0]);
    assert_eq!(read(&mut guest, 598, 2), [0, 0xcc]);
}

#[test]
fn the_driver_is_notified_once_for_each_size() {
    let image = Image::new();
    let guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let is_told = || guest.device.announced_sectors.load(Ordering::Relaxed);
    assert_eq!(guest.configuration_generation(), 0);
    resize(&guest, 256).unwrap();
    assert_eq!(guest.configuration_generation(), 0);
    resize(&guest, 512).unwrap();
    resize(&guest, 512).unwrap();
    assert_eq!((guest.configuration_generation(), is_told()), (1, 512));
    // A stopped device sends no notification, but continues later.
    let queues = guest.device.stop().wait(Duration::from_secs(10)).unwrap();
    resize(&guest, 1024).unwrap();
    guest.resume(queues);
    assert_eq!((guest.configuration_generation(), is_told()), (2, 1024));
}

#[test]
fn a_former_driver_is_not_notified() {
    let image = Image::new();
    let guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    drop(guest.stop());
    guest.device.forget_driver();
    resize(&guest, 512).unwrap();
    assert_eq!(guest.configuration_generation(), 0);
}

#[test]
fn a_driver_is_notified_of_a_size_that_changed_before_its_activation() {
    let image = Image::new();
    let worker = Arc::new(Worker::start("test").unwrap());
    let disk = image.open(ImageAccess::ReadWrite).unwrap();
    let block = Block::new(
        vec![worker],
        disk,
        IoMethod::IoUring,
        rings(),
        RateLimits::default(),
    )
    .unwrap();
    // The driver reads the capacity before the activation.
    assert_eq!(capacity(&block), 256);
    block.resize(ByteSize::from_kib(256)).unwrap();
    let guest = Guest::start(block, FEATURE_FLUSH);
    assert_eq!(guest.configuration_generation(), 1);
}
