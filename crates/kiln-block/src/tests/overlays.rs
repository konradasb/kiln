//! Tests of disks with an overlay.

use kiln_overlay::{Layers, Overlay, OverlayError, Place, WhenNew};

use super::*;
use crate::disk_writer::WrittenTo;

/// The number of sectors of the disk.
pub(super) const COUNT: u64 = 256;

impl Image {
    /// Returns the path of the overlay.
    pub(super) fn overlay(&self) -> PathBuf {
        self.0.with_extension("overlay")
    }

    fn open_overlaid(&self, when_new: WhenNew) -> Result<Disk, DiskError> {
        self.open(ImageAccess::ReadOnly)?
            .with_overlay(&self.overlay(), &[], when_new)
    }

    pub(super) fn start_overlaid(&self, features: u64) -> Guest {
        let worker = Arc::new(Worker::start("test").unwrap());
        let disk = self.open_overlaid(WhenNew::Create).unwrap();
        Guest::start(
            Block::new(vec![worker], disk, self.1, rings(), RateLimits::default()).unwrap(),
            features,
        )
    }

    /// Opens the overlay as another process would find it in the file.
    fn committed(&self) -> Overlay {
        let file = File::open(self.overlay()).unwrap();
        Overlay::open(&file, COUNT, Layers::none(COUNT), WhenNew::Refuse).unwrap()
    }
}

/// Reads the whole disk.
pub(super) fn read_all(guest: &mut Guest) -> Vec<u8> {
    let sectors = (0..COUNT).step_by(64).map(|sector| {
        guest.write(DATA, &[&[0; 8][..], &sector.to_le_bytes()].concat());
        let buffers = [(DATA + 0x1000, 0x8000), (DATA + 0xfff, 1)];
        guest.ask(0, &[(DATA, 16)], &buffers);
        assert_eq!(guest.answers(0, 1)[0].1, 0x8001);
        assert_eq!(guest.read(DATA + 0xfff, 1), [DONE]);
        guest.read(DATA + 0x1000, 0x8000)
    });
    sectors.collect::<Vec<_>>().concat()
}

pub(super) fn write(guest: &mut Guest, sector: u64, value: u8) {
    guest.write(DATA + 0x1000, &[value; SECTOR]);
    assert_eq!(ask(guest, WRITE, sector, 512, 0), (DONE, 1));
}

#[test]
fn writes_go_to_the_overlay() {
    let image = Image::new();
    let mut expected = content();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    assert_eq!(guest.device.features() & FEATURE_READ_ONLY, 0);
    // A read of the whole disk alternates between the files many times.
    for sector in (3..200).step_by(2) {
        write(&mut guest, sector, 0xaa);
        let start = usize::try_from(sector).unwrap() * SECTOR;
        expected[start..start + SECTOR].fill(0xaa);
    }
    assert!(read_all(&mut guest) == expected);
    assert_eq!(image.committed().run(0..COUNT).end, COUNT);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    let run = image.committed().run(3..COUNT);
    assert_eq!((run.place, run.end), (Place::Overlay, 4));
    drop(guest);

    assert!(read_all(&mut image.start_overlaid(FEATURE_FLUSH)) == expected);
    assert!(fs::read(&image.0).unwrap() == content());
    // Without the overlay, the disk has its initial content.
    fs::remove_file(image.overlay()).unwrap();
    assert!(read_all(&mut image.start_overlaid(FEATURE_FLUSH)) == content());
}

#[test]
fn a_driver_without_flush_receives_durable_writes_to_an_overlay() {
    let image = Image::new();
    let mut guest = image.start_overlaid(0);
    for sector in [0, COUNT - 1] {
        write(&mut guest, sector, 0xaa);
        assert_eq!(image.committed().run(sector..COUNT).place, Place::Overlay);
    }
}

#[test]
fn a_flush_covers_all_completed_writes() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    for sector in 0..100 {
        write(&mut guest, sector, 0xaa);
        // Two concurrent flushes: the second can arrive during the commit for the first.
        guest.write(
            DATA,
            &[FLUSH.to_le_bytes(), [0; 4], [0; 4], [0; 4]].concat(),
        );
        guest.ask(0, &[(DATA, 16)], &[(DATA + 0xffe, 1)]);
        guest.ask(0, &[(DATA, 16)], &[(DATA + 0xfff, 1)]);
        guest.answers(0, 2);
        assert_eq!(guest.read(DATA + 0xffe, 2), [DONE; 2]);
        assert_eq!(image.committed().run(0..COUNT).end, sector + 1);
    }
}

#[test]
fn a_disk_at_rest_can_be_copied() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 7, 0xaa);
    let writer = guest.device.disk_writer();
    // A disk with an active driver cannot be copied.
    writer.write(|| true).unwrap();
    assert_eq!(image.committed().run(7..8).place, Place::Base);
    let queues = guest.stop();
    writer.write(|| false).unwrap();
    assert_eq!(image.committed().run(7..8).place, Place::Base);
    writer.write(|| true).unwrap();
    assert_eq!(image.committed().run(7..8).place, Place::Overlay);
    guest.resume(queues);
    write(&mut guest, 8, 0xbb);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    assert_eq!(image.committed().run(7..COUNT).end, 9);
}

#[test]
fn a_writable_base_is_synced_through_a_second_descriptor() {
    let image = Image::new();
    let guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let writer = guest.device.disk_writer();
    // Other processes see each write immediately, but it may not be durable.
    assert!(!writer.has_changes());
    assert!(matches!(writer.0, WrittenTo::Disk(_)));
    writer.write(|| true).unwrap();

    let guest = Image::new().start(ImageAccess::ReadOnly, 0);
    assert!(matches!(guest.device.disk_writer().0, WrittenTo::Nothing));
}

#[test]
fn a_disk_with_an_overlay_continues_after_a_stop() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    let mut expected = content();
    for value in 1..50 {
        write(&mut guest, value.into(), value);
        // A flush may be in progress when the device is to stop.
        guest.write(
            DATA,
            &[FLUSH.to_le_bytes(), [0; 4], [0; 4], [0; 4]].concat(),
        );
        guest.ask(0, &[(DATA, 16)], &[(DATA + 0xfff, 1)]);
        let queues = guest.stop();
        guest.resume(queues);
        guest.answers(0, 1);
        let start = usize::from(value) * SECTOR;
        expected[start..start + SECTOR].fill(value);
    }
    assert_eq!(image.committed().run(1..COUNT).end, 50);
    assert!(read_all(&mut guest) == expected);
}

#[cfg(target_os = "linux")]
#[test]
fn a_disk_with_an_overlay_works_after_a_start_that_failed() {
    let (image, other) = (Image::new(), Image::new());
    let worker = Arc::new(Worker::start("test").unwrap());
    let start = |image: &Image| {
        let disk = image.open_overlaid(WhenNew::Create).unwrap();
        let workers = vec![Arc::clone(&worker)];
        let block = Block::new(workers, disk, image.1, rings(), RateLimits::default());
        Guest::start(block.unwrap(), FEATURE_FLUSH)
    };
    let (mut guest, other) = (start(&image), start(&other));
    write(&mut guest, 1, 0xaa);
    let mut queues = guest.stop();
    // The worker refuses an event that it already has.
    let taken = other.stop();
    queues[0].notifications = Arc::clone(&taken[0].notifications);
    other.resume(taken);
    let refused = guest.try_to_resume(queues).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
    assert!(guest.stop().is_empty());

    let mut guest = Guest::start(guest.device, FEATURE_FLUSH);
    let mut expected = content();
    expected[SECTOR..2 * SECTOR].fill(0xaa);
    assert!(read_all(&mut guest) == expected);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
}

#[test]
fn an_overlay_belongs_to_one_vm_and_one_disk() {
    let image = Image::new();
    let refused = image.open_overlaid(WhenNew::Refuse).unwrap_err();
    assert!(
        matches!(refused, DiskError::Image(ImageError::Open(_))),
        "{refused}"
    );
    let _guest = image.start_overlaid(FEATURE_FLUSH);
    // Several disks can share a base, but not an overlay.
    let refused = image.open_overlaid(WhenNew::Create).unwrap_err();
    assert!(
        matches!(refused, DiskError::Image(ImageError::InUse)),
        "{refused}"
    );
    let refused = image.open(ImageAccess::ReadWrite).unwrap_err();
    assert!(
        matches!(refused, DiskError::Image(ImageError::InUse)),
        "{refused}"
    );
    let open = |path: &std::path::Path| {
        let base = image.open(ImageAccess::ReadOnly).unwrap();
        base.with_overlay(path, &[], WhenNew::Create).unwrap_err()
    };
    let refused = open(&env::temp_dir());
    assert!(matches!(refused, DiskError::OverlayNotAFile), "{refused}");
    let other = Image::new();
    let refused = open(&other.0);
    let expected = matches!(refused, DiskError::Overlay(OverlayError::NotAnOverlay));
    assert!(expected, "{refused}");
    assert!(fs::read(&other.0).unwrap() == content());
}
