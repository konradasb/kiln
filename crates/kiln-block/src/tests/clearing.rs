//! Tests of discard and write-zeroes.

use std::num::NonZero;
use std::os::unix::fs::MetadataExt;

use kiln_overlay::{Layers, Overlay, WhenNew};
use kiln_rate_limit::{Rate, RateLimit};

use super::*;
use crate::request::MAX_CLEARED_SECTORS;

/// Write-zeroes may deallocate the sectors.
pub(super) const UNMAP: u32 = 1;

/// Submits a request with one segment, and returns its status.
pub(super) fn clear(guest: &mut Guest, kind: u32, sector: u64, count: usize, flags: u32) -> u8 {
    let count = u32::try_from(count).unwrap().to_le_bytes();
    let segment = [&sector.to_le_bytes()[..], &count, &flags.to_le_bytes()];
    guest.write(DATA + 0x1000, &segment.concat());
    ask(guest, kind, 0, 16, 0).0
}

/// Returns the initial content with zeros in these sectors.
fn content_without(sectors: std::ops::Range<usize>) -> Vec<u8> {
    let mut content = content();
    content[sectors.start * SECTOR..sectors.end * SECTOR].fill(0);
    content
}

#[test]
fn cleared_sectors_of_a_raw_disk_are_holes() {
    for kind in [DISCARD, WRITE_ZEROES] {
        let image = Image::new();
        let blocks = || fs::metadata(&image.0).unwrap().blocks();
        let before = blocks();
        let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
        let flags = if kind == DISCARD { 0 } else { UNMAP };
        assert_eq!(clear(&mut guest, kind, 64, 128, flags), DONE);
        assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
        let expected = content_without(64..192);
        assert!(overlays::read_all(&mut guest) == expected);
        assert!(fs::read(&image.0).unwrap() == expected);
        assert_eq!(blocks(), before - 128);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn zeros_that_keep_their_storage_depend_on_the_file_system() {
    let image = Image::new();
    let before = fs::metadata(&image.0).unwrap().blocks();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let status = clear(&mut guest, WRITE_ZEROES, 64, 128, 0);
    // A tmpfs does not support it, and the driver then writes zeros.
    let expected = match status {
        DONE => content_without(64..192),
        _ => content(),
    };
    assert!([DONE, UNSUPPORTED].contains(&status));
    assert!(overlays::read_all(&mut guest) == expected);
    assert!(fs::metadata(&image.0).unwrap().blocks() >= before);
}

#[test]
fn invalid_segments_change_nothing() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let maximum = usize::try_from(MAX_CLEARED_SECTORS).unwrap();
    for kind in [DISCARD, WRITE_ZEROES] {
        for (sector, count, flags, status) in [
            (overlays::COUNT, 0, 0, DONE),
            (overlays::COUNT, 1, 0, FAILED),
            (0, SECTOR_COUNT + 1, 0, FAILED),
            (u64::MAX, 1, 0, FAILED),
            (0, maximum + 1, 0, FAILED),
            (0, 1, 2, UNSUPPORTED),
        ] {
            assert_eq!(clear(&mut guest, kind, sector, count, flags), status);
        }
        // No segment, a part of one, and two.
        for size in [0, 15, 32] {
            assert_eq!(ask(&mut guest, kind, 0, size, 0).0, FAILED);
        }
    }
    assert_eq!(clear(&mut guest, DISCARD, 0, 1, UNMAP), UNSUPPORTED);
    assert!(overlays::read_all(&mut guest) == content());

    let mut guest = Image::new().start(ImageAccess::ReadOnly, 0);
    let offered = guest.device.features() & (FEATURE_DISCARD | FEATURE_WRITE_ZEROES);
    assert_eq!(offered, 0);
    assert_eq!(clear(&mut guest, DISCARD, 0, 1, 0), FAILED);
    assert_eq!(clear(&mut guest, WRITE_ZEROES, 0, 1, UNMAP), FAILED);
    let activity = guest.device.activity();
    assert_eq!((activity.invalid_requests, activity.failures), (2, 0));
}

#[test]
fn a_driver_without_flush_writes_zeros_itself() {
    // The zeros would not be durable at completion.
    let mut guest = Image::new().start(ImageAccess::ReadWrite, 0);
    assert_eq!(clear(&mut guest, WRITE_ZEROES, 0, 8, UNMAP), UNSUPPORTED);
    assert!(overlays::read_all(&mut guest) == content());
}

#[test]
fn zeros_on_an_overlay_hide_the_base() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    overlays::write(&mut guest, 70, 0xaa);
    for flags in [0, UNMAP] {
        assert_eq!(clear(&mut guest, WRITE_ZEROES, 64, 128, flags), DONE);
    }
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    let expected = content_without(64..192);
    assert!(overlays::read_all(&mut guest) == expected);
    drop(guest);
    assert!(overlays::read_all(&mut image.start_overlaid(FEATURE_FLUSH)) == expected);
    assert!(fs::read(&image.0).unwrap() == content());
}

#[cfg(target_os = "linux")]
#[test]
fn a_discard_frees_only_sectors_of_the_overlay() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    for sector in 64..80 {
        overlays::write(&mut guest, sector, 0xaa);
    }
    let blocks = || fs::metadata(image.overlay()).unwrap().blocks();
    let before = blocks();
    assert_eq!(clear(&mut guest, DISCARD, 0, SECTOR_COUNT, 0), DONE);
    assert_eq!(blocks(), before - 16);
    // The other sectors still come from the base, and the overlay does not contain them.
    assert!(overlays::read_all(&mut guest) == content_without(64..80));
    assert!(fs::read(&image.0).unwrap() == content());
}

#[test]
fn the_time_of_a_discard_does_not_depend_on_the_layers() {
    let count = u64::from(MAX_CLEARED_SECTORS);
    let image = Image::new();
    let base = File::options().write(true).open(&image.0).unwrap();
    base.set_len(count * 512).unwrap();
    // The layer contains every second sector.
    let mut options = File::options();
    let options = options.read(true).write(true).create_new(true);
    let file = options.open(image.overlay()).unwrap();
    let mut layer = Overlay::open(&file, count, Layers::none(count), WhenNew::Create).unwrap();
    for sector in (0..count).step_by(2) {
        layer.insert(sector..sector + 1);
    }
    layer.begin_freeze(&file).unwrap();
    layer.finish_freeze(&file).unwrap();
    drop((layer, file));
    let own = image.new_overlay("child");
    let disk = image.open(ImageAccess::ReadOnly).unwrap();
    let disk = disk.with_overlay(&own, &[image.overlay().into()], WhenNew::Create);
    let mut guest = forks::start(disk.unwrap());
    overlays::write(&mut guest, count - 1, 0xaa);

    // A busy host can delay any request, but not all of them.
    let fastest = [(); 16].map(|()| {
        let started = Instant::now();
        let whole = usize::try_from(count).unwrap();
        assert_eq!(clear(&mut guest, DISCARD, 0, whole, 0), DONE);
        started.elapsed()
    });
    let fastest = fastest.into_iter().min().unwrap();
    assert!(fastest < Duration::from_millis(60), "{fastest:?}");
}

#[test]
fn zeros_that_keep_their_storage_use_the_bandwidth() {
    let rate = Rate {
        per_second: NonZero::new(1 << 20).unwrap(),
        burst: Some(0),
    };
    let limit = RateLimit {
        bandwidth: Some(rate),
        ..RateLimit::default()
    };
    let limits = RateLimits::new(limit, None);
    let image = Image::new();
    let mut guest = image.start_limited(ImageAccess::ReadWrite, FEATURE_FLUSH, limits.clone());
    // The flush waits for the bandwidth of the requests before it.
    let mut time_after = |requests: &[(u32, u32)]| {
        let started = Instant::now();
        for (kind, flags) in requests {
            clear(&mut guest, *kind, 0, 256, *flags);
        }
        ask(&mut guest, FLUSH, 0, 0, 0);
        started.elapsed()
    };
    // Each request covers 128 KiB, which is the data of 125 ms.
    assert!(time_after(&[(WRITE_ZEROES, 0)]) >= Duration::from_millis(100));
    // The storage determines the duration of the other requests, but not their pauses.
    let throttled = limits.throttled();
    time_after(&[(DISCARD, 0), (WRITE_ZEROES, UNMAP)]);
    assert_eq!(limits.throttled(), throttled);
}
