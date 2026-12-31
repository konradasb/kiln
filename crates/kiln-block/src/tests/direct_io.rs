//! Tests of disks that bypass the page cache of the host.

use std::ops::ControlFlow;
use std::os::unix::fs::OpenOptionsExt;

use kiln_image::{Alignment, AlignmentError};
use kiln_overlay::WhenNew;
use rustix::fs::{OFlags, fcntl_getfl};

use super::forks::settler_of;
use super::formatted_images::Qcow2;
use super::overlays::{read_all, write};
use super::*;

/// The size of the largest supported block.
const BLOCK: usize = 4096;

/// The way in which a disk learns the alignment of its image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Blocks {
    /// The disk opens the image and queries the alignment.
    Queried,
    /// Another process has opened the image, so the disk assumes blocks of 4096 bytes.
    Assumed,
}

/// Creates an image on a file system with direct I/O. Returns nothing if the host has none in
/// `/var/tmp`, which is not a tmpfs on common hosts.
fn direct_image(method: IoMethod) -> Option<Image> {
    let mut image = Image::in_directory(Path::new("/var/tmp"));
    image.1 = method;
    match open(&image, ImageAccess::ReadOnly, Blocks::Queried) {
        Err(ImageError::DirectIo(AlignmentError::NotSupported | AlignmentError::InMemory)) => {
            eprintln!("skipped, because /var/tmp does not support direct I/O");
            None
        }
        result => {
            result.unwrap();
            Some(image)
        }
    }
}

/// Opens the disk without the page cache.
fn open(image: &Image, access: ImageAccess, blocks: Blocks) -> Result<Disk, ImageError> {
    match blocks {
        Blocks::Queried => {
            let image = kiln_image::Image::open_with(&image.0, access, PageCache::Bypassed)?;
            Disk::from_image(image, "disk0")
        }
        Blocks::Assumed => {
            let mut options = File::options();
            options
                .read(true)
                .write(access == ImageAccess::ReadWrite)
                .custom_flags(OFlags::DIRECT.bits().cast_signed());
            let file = options.open(&image.0).unwrap();
            Disk::from_file(file, access, "disk0", WhenInUse::Wait)
        }
    }
}

/// Opens the disk with an overlay.
fn open_overlaid(image: &Image, blocks: Blocks) -> Disk {
    let base = open(image, ImageAccess::ReadOnly, blocks).unwrap();
    let disk = base.with_overlay(&image.overlay(), &[], WhenNew::Create);
    disk.unwrap()
}

/// Starts a guest with this number of queues, each with its own worker.
fn start_with_queues(disk: Disk, method: IoMethod, queue_count: usize) -> Guest {
    let workers = (0..queue_count).map(|_| Arc::new(Worker::start("test").unwrap()));
    let block = Block::new(
        workers.collect(),
        disk,
        method,
        rings(),
        RateLimits::default(),
    );
    Guest::start(block.unwrap(), FEATURE_FLUSH | FEATURE_SEVERAL_QUEUES)
}

fn start(disk: Disk, method: IoMethod) -> Guest {
    start_with_queues(disk, method, 1)
}

/// Returns an overlay for a fork of a disk without the page cache.
fn new_overlay(image: &Image, name: &str) -> NewOverlay {
    let location = OverlayLocation::File(image.new_overlay(name));
    NewOverlay::create_with(location, PageCache::Bypassed).unwrap()
}

/// Submits a request for one sector without waiting for it. All addresses are at a multiple of 512
/// bytes, but not of 4096.
fn submit(guest: &mut Guest, queue: usize, number: usize, kind: u32, sector: usize) -> u64 {
    let address = DATA + u64::try_from((queue * 64 + number) * 0x400).unwrap();
    let header = [kind.to_le_bytes(), [0; 4]].concat();
    let sector = u64::try_from(sector).unwrap().to_le_bytes();
    guest.write(address, &[&header[..], &sector].concat());
    let data = (address + 0x200, 512);
    let status = (address + 0x100, 1);
    guest.write(status.0, &[0xff]);
    if kind == READ {
        guest.ask(queue, &[(address, 16)], &[data, status]);
    } else {
        guest.ask(queue, &[(address, 16), data], &[status]);
    }
    address
}

#[test]
fn all_files_of_the_disk_bypass_the_page_cache() {
    let Some(image) = direct_image(IoMethod::IoUring) else {
        return;
    };
    let disk = open_overlaid(&image, Blocks::Queried);
    assert_eq!(IoMethod::of_disk(&disk, &rings()), IoMethod::IoUring);
    let files: Vec<_> = disk.served_files().collect();
    assert_eq!(files.len(), 2);
    for file in files {
        assert!(fcntl_getfl(file).unwrap().contains(OFlags::DIRECT));
    }
    assert!(
        image
            .open(ImageAccess::ReadOnly)
            .unwrap()
            .alignment()
            .is_none()
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn a_disk_without_the_page_cache_is_an_array_of_sectors(
        is_overlaid in any::<bool>(),
        method in prop::sample::select(METHODS),
        blocks in prop::sample::select(&[Blocks::Queried, Blocks::Assumed]),
        operations in operations(),
    ) {
        let Some(image) = direct_image(method) else {
            return Ok(());
        };
        let disk = if is_overlaid {
            open_overlaid(&image, blocks)
        } else {
            open(&image, ImageAccess::ReadWrite, blocks).unwrap()
        };
        let mut guest = start(disk, method);
        let expected = execute_all(&mut guest, operations)?;
        drop(guest);
        let is_right = fs::read(&image.0)? == if is_overlaid { content() } else { expected };
        prop_assert!(is_right);
    }
}

#[test]
fn aligned_requests_of_any_size_are_complete() {
    for blocks in [Blocks::Queried, Blocks::Assumed] {
        let Some(image) = direct_image(IoMethod::IoUring) else {
            return;
        };
        let disk = open(&image, ImageAccess::ReadWrite, blocks).unwrap();
        let mut guest = start(disk, IoMethod::IoUring);
        let size = SECTOR_COUNT * SECTOR;
        let data: Vec<u8> = (0..251).cycle().take(size).collect();
        guest.write(DATA + 0x1000, &data);
        let all = u64::try_from(size).unwrap();
        assert_eq!(ask(&mut guest, WRITE, 0, all, 0), (DONE, 1));
        assert!(fs::read(&image.0).unwrap() == data);
        guest.write(DATA + 0x1000, &vec![0; size]);
        assert_eq!(ask(&mut guest, READ, 0, 0, all).0, DONE);
        assert!(guest.read(DATA + 0x1000, size) == data);
    }
}

#[test]
fn simultaneous_writes_to_the_same_block_are_all_kept() {
    // Every queue writes one sector of each block, in a different order.
    const QUEUES: usize = 4;
    const BLOCKS: usize = 16;
    for method in [IoMethod::IoUring, IoMethod::Synchronous] {
        for is_overlaid in [false, true] {
            let Some(image) = direct_image(method) else {
                return;
            };
            let disk = if is_overlaid {
                open_overlaid(&image, Blocks::Assumed)
            } else {
                open(&image, ImageAccess::ReadWrite, Blocks::Assumed).unwrap()
            };
            let mut guest = start_with_queues(disk, method, QUEUES);
            let mut expected = content();
            for round in 0..20_u8 {
                for number in 0..BLOCKS {
                    for queue in 0..QUEUES {
                        let block = (number * (2 * queue + 1)) % BLOCKS;
                        let sector = block * BLOCK / SECTOR + 2 * queue;
                        let value = round.wrapping_mul(31) ^ u8::try_from(sector).unwrap();
                        let data = DATA + u64::try_from((queue * 64 + number) * 0x400).unwrap();
                        guest.write(data + 0x200, &[value; SECTOR]);
                        let address = submit(&mut guest, queue, number, WRITE, sector);
                        assert_eq!(address, data);
                        expected[sector * SECTOR..][..SECTOR].fill(value);
                    }
                }
                for queue in 0..QUEUES {
                    guest.answers(queue, BLOCKS);
                    for number in 0..BLOCKS {
                        let status = DATA + u64::try_from((queue * 64 + number) * 0x400).unwrap();
                        assert_eq!(guest.read(status + 0x100, 1), [DONE]);
                    }
                }
                let read = read_all(&mut guest);
                assert!(read == expected, "round {round}, {method:?}, {is_overlaid}");
            }
        }
    }
}

#[test]
fn more_unaligned_requests_than_buffers_complete() {
    const COUNT: usize = 60;
    for method in [IoMethod::IoUring, IoMethod::Synchronous] {
        let Some(image) = direct_image(method) else {
            return;
        };
        let disk = open(&image, ImageAccess::ReadWrite, Blocks::Assumed).unwrap();
        let mut guest = start(disk, method);
        for _ in 0..10 {
            let addresses = (0..COUNT).map(|number| {
                let sector = number * 4 + 1;
                (submit(&mut guest, 0, number, READ, sector), sector)
            });
            let addresses: Vec<_> = addresses.collect();
            guest.answers(0, COUNT);
            for (address, sector) in addresses {
                assert_eq!(guest.read(address + 0x100, 1), [DONE]);
                let expected = [u8::try_from(sector).unwrap(); SECTOR];
                assert_eq!(guest.read(address + 0x200, SECTOR), expected);
            }
            // A disk stops only after all requests that wait for a buffer.
            let queues = guest.stop();
            guest.resume(queues);
        }
    }
}

#[test]
fn a_read_only_image_can_end_within_a_block() {
    let Some(image) = direct_image(IoMethod::IoUring) else {
        return;
    };
    let file = File::options().write(true).open(&image.0).unwrap();
    file.set_len(u64::try_from(10 * SECTOR + 7).unwrap())
        .unwrap();
    for blocks in [Blocks::Queried, Blocks::Assumed] {
        let disk = open(&image, ImageAccess::ReadOnly, blocks).unwrap();
        let mut guest = start(disk, IoMethod::IoUring);
        assert_eq!(ask(&mut guest, READ, 7, 0, 1536), (DONE, 1537));
        assert_eq!(guest.read(DATA + 0x1400, SECTOR), [9; SECTOR]);
        drop(guest);
        // The guest can write to all sectors of an overlay, including the last.
        let mut guest = start(open_overlaid(&image, blocks), IoMethod::IoUring);
        write(&mut guest, 9, 0xaa);
        assert_eq!(ask(&mut guest, READ, 8, 0, 1024), (DONE, 1025));
        assert_eq!(guest.read(DATA + 0x1000, SECTOR), [8; SECTOR]);
        assert_eq!(guest.read(DATA + 0x1200, SECTOR), [0xaa; SECTOR]);
        drop(guest);
        fs::remove_file(image.overlay()).unwrap();
    }
    let refused = open(&image, ImageAccess::ReadWrite, Blocks::Assumed).unwrap_err();
    assert!(
        matches!(refused, ImageError::PartialBlock { .. }),
        "{refused}"
    );
}

#[test]
fn a_disk_grows_only_by_whole_blocks() {
    let Some(image) = direct_image(IoMethod::IoUring) else {
        return;
    };
    let disk = open(&image, ImageAccess::ReadWrite, Blocks::Assumed).unwrap();
    let mut guest = start(disk, IoMethod::IoUring);
    let size = u64::try_from(content().len()).unwrap();
    let refused = guest.device.resize(ByteSize::from_bytes(size + 512));
    let refused = refused.unwrap_err();
    let is_expected = matches!(refused, DiskError::Image(ImageError::PartialBlock { .. }));
    assert!(is_expected, "{refused}");
    assert_eq!(fs::metadata(&image.0).unwrap().len(), size);
    guest
        .device
        .resize(ByteSize::from_bytes(size + 4096))
        .unwrap();
    write(&mut guest, size / 512 + 3, 0xaa);
    let file = fs::read(&image.0).unwrap();
    let start = content().len() + 3 * SECTOR;
    assert_eq!(file[start..start + SECTOR], [0xaa; SECTOR]);
}

#[test]
fn a_passed_layer_must_bypass_the_page_cache_too() {
    let Some(image) = direct_image(IoMethod::IoUring) else {
        return;
    };
    let mut guest = start(open_overlaid(&image, Blocks::Queried), IoMethod::IoUring);
    write(&mut guest, 1, 0xaa);
    let queues = guest.stop();
    let frozen = guest.device.freeze_overlay(new_overlay(&image, "second"));
    settler_of(frozen.unwrap()).run(WhenFull::Fail).unwrap();
    drop((queues, guest));

    let open_with = |flags: OFlags| {
        let mut options = File::options();
        options.read(true).custom_flags(flags.bits().cast_signed());
        let layer = LayerFile::Open {
            path: "/dev/fd/5".into(),
            file: Arc::new(options.open(image.overlay()).unwrap()),
        };
        let base = open(&image, ImageAccess::ReadOnly, Blocks::Queried).unwrap();
        base.with_overlay(&image.new_overlay("second"), &[layer], WhenNew::Refuse)
    };
    let error = open_with(OFlags::empty()).unwrap_err();
    let DiskError::Layer { source, .. } = &error else {
        panic!("{error}");
    };
    let is_expected = matches!(
        **source,
        DiskError::Image(ImageError::DirectIo(AlignmentError::NotDirect))
    );
    assert!(is_expected, "{error}");
    let mut guest = start(open_with(OFlags::DIRECT).unwrap(), IoMethod::IoUring);
    assert!(read_all(&mut guest)[SECTOR..2 * SECTOR] == [0xaa; SECTOR]);
}

#[test]
fn a_fork_requires_an_overlay_without_the_page_cache() {
    let Some(image) = direct_image(IoMethod::IoUring) else {
        return;
    };
    let mut parent = start(open_overlaid(&image, Blocks::Queried), IoMethod::IoUring);
    write(&mut parent, 1, 0xaa);
    let queues = parent.stop();
    let cached = image.create_overlay("upper");
    let refused = parent.device.freeze_overlay(cached).unwrap_err();
    let is_expected = matches!(
        refused,
        DiskError::Image(ImageError::DirectIo(AlignmentError::NotDirect))
    );
    assert!(is_expected, "{refused}");
    let frozen = parent.device.freeze_overlay(new_overlay(&image, "parent"));
    let settler = settler_of(frozen.unwrap());
    let child = parent.device.share_disk(Some(new_overlay(&image, "child")));
    let mut child = start(child.unwrap(), IoMethod::IoUring);
    parent.resume(queues);
    settler.run(WhenFull::Fail).unwrap();

    write(&mut parent, 2, 0xbb);
    write(&mut child, 3, 0xcc);
    let with = |changes: &[(usize, u8)]| super::forks::content_with(changes);
    assert!(read_all(&mut parent) == with(&[(1, 0xaa), (2, 0xbb)]));
    assert!(read_all(&mut child) == with(&[(1, 0xaa), (3, 0xcc)]));
}

#[test]
fn a_snapshot_reads_overlays_and_layers_without_the_page_cache() {
    let Some(image) = direct_image(IoMethod::IoUring) else {
        return;
    };
    let mut guest = start(open_overlaid(&image, Blocks::Queried), IoMethod::IoUring);
    write(&mut guest, 1, 0xaa);
    write(&mut guest, 9, 0xaa);
    let queues = guest.stop();
    let frozen = guest.device.freeze_overlay(new_overlay(&image, "parent"));
    settler_of(frozen.unwrap()).run(WhenFull::Fail).unwrap();
    guest.resume(queues);
    write(&mut guest, 2, 0xbb);
    let _queues = guest.stop();
    let copy = guest.device.disk_copy(SnapshotBasis::ListedLayers).unwrap();
    let mut overlay = vec![0; usize::try_from(copy.file_size()).unwrap()];
    let read = copy.read(
        |_| true,
        |position, data| {
            overlay[usize::try_from(position).unwrap()..][..data.len()].copy_from_slice(data);
            Ok(())
        },
    );
    assert_eq!(read.unwrap(), ControlFlow::Continue(()));
    drop(copy);
    drop(guest);

    // The merge of the layer and the snapshot contains all writes.
    let saved = image.new_overlay("second");
    fs::write(&saved, overlay).unwrap();
    let merged = image.new_overlay("merged");
    merge_layers(&[image.overlay(), saved], &merged, || true).unwrap();
    let base = open(&image, ImageAccess::ReadOnly, Blocks::Queried).unwrap();
    let disk = base.with_new_overlay(new_overlay(&image, "third"), &[merged.into()], &[]);
    let mut guest = start(disk.unwrap(), IoMethod::IoUring);
    let expected = super::forks::content_with(&[(1, 0xaa), (2, 0xbb), (9, 0xaa)]);
    assert!(read_all(&mut guest) == expected);
}

#[test]
fn compressed_images_are_read_without_the_page_cache() {
    for method in [IoMethod::SynchronousWrites, IoMethod::Synchronous] {
        let Some(raw) = direct_image(method) else {
            return;
        };
        let image = Qcow2::on(raw);
        let file =
            kiln_image::Image::open_with(&image.path(), ImageAccess::ReadOnly, PageCache::Bypassed);
        let referenced = [image.0.0.clone()];
        let disk =
            Disk::from_formatted_image(file.unwrap(), ImageFormat::Qcow2, &referenced, "disk0");
        let disk = disk.unwrap();
        assert!(
            disk.alignment()
                .is_some_and(|alignment| alignment.divides(4096))
        );
        assert_eq!(
            Alignment::MAX.coarser(disk.alignment().unwrap()),
            Alignment::MAX
        );
        let mut guest = start(disk, method);
        assert!(read_all(&mut guest) == content(), "{method:?}");
    }
}
