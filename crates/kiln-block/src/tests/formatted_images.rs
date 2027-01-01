//! Tests of disks whose image is not raw.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;

use kiln_image_formats::writer::{Cluster, Qcow2Settings, Qcow2Writer};
use kiln_overlay::WhenNew;

use super::overlays::{read_all, write};
use super::*;
use crate::converting::convert_image;

/// The size of a cluster.
const CLUSTER: usize = 4096;

/// A qcow2 image on a raw backing file. The files are deleted at the end of the test.
pub(super) struct Qcow2(pub(super) Image);

impl Qcow2 {
    /// Creates an image with the content of [`content`]. The clusters are alternately compressed,
    /// in the image and in the backing file, and are not in order.
    fn new(method: IoMethod) -> Self {
        Self::on(Image::with_method(method))
    }

    /// Creates the image like [`Self::new`], with `raw` as the backing file.
    pub(super) fn on(raw: Image) -> Self {
        let image = Self(raw);
        let content = content();
        let file = File::create_new(image.path()).unwrap();
        let name = image.0.0.file_name().unwrap().to_str().unwrap();
        let settings = Qcow2Settings {
            cluster_bits: 12,
            size: u64::try_from(content.len()).unwrap(),
            backing: Some((name.to_owned(), "raw".to_owned())),
            ..Qcow2Settings::default()
        };
        let mut writer = Qcow2Writer::new(&file, None, settings);
        let clusters: Vec<_> = (0..).zip(content.chunks(CLUSTER)).collect();
        for (index, cluster) in clusters.into_iter().rev() {
            match index % 3 {
                0 => writer.write(index, Cluster::Compressed(cluster)).unwrap(),
                1 => writer.write(index, Cluster::Data(cluster)).unwrap(),
                _ => {}
            }
        }
        writer.finish().unwrap();
        image
    }

    pub(super) fn path(&self) -> PathBuf {
        self.0.0.with_extension("qcow2")
    }

    /// Returns the path of an image whose backing file is this one.
    fn upper_path(&self) -> PathBuf {
        self.0.0.with_extension("upper")
    }

    pub(super) fn open(&self) -> Result<Disk, DiskError> {
        self.open_with(std::slice::from_ref(&self.0.0))
    }

    fn open_with(&self, referenced: &[PathBuf]) -> Result<Disk, DiskError> {
        let image = kiln_image::Image::open(&self.path(), ImageAccess::ReadOnly)?;
        Disk::from_formatted_image(image, ImageFormat::Qcow2, referenced, "disk0")
    }

    fn open_overlaid(&self) -> Disk {
        let disk = self.open().unwrap();
        disk.with_overlay(&self.0.overlay(), &[], WhenNew::Create)
            .unwrap()
    }

    pub(super) fn start(&self, disk: Disk) -> Guest {
        let worker = Arc::new(Worker::start("test").unwrap());
        let block = Block::new(vec![worker], disk, self.0.1, rings(), RateLimits::default());
        Guest::start(block.unwrap(), FEATURE_FLUSH)
    }
}

impl Drop for Qcow2 {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.path());
        let _ = fs::remove_file(self.0.0.with_extension("raw"));
    }
}

#[test]
fn every_method_reads_a_qcow2_image() {
    for method in METHODS {
        let image = Qcow2::new(*method);
        let mut guest = image.start(image.open().unwrap());
        assert!(read_all(&mut guest) == content(), "{method:?}");
        // The guest cannot write to the image.
        assert_ne!(guest.device.features() & FEATURE_READ_ONLY, 0);
        assert_eq!(ask(&mut guest, WRITE, 0, 512, 0), (FAILED, 0));
        // Reads within clusters, and across the boundary between two places.
        for sector in 0..255 {
            assert_eq!(ask(&mut guest, READ, sector, 0, 1024), (DONE, 1025));
            let expected = u8::try_from(sector).unwrap();
            let read = guest.read(DATA + 0x1000, 2 * SECTOR);
            assert_eq!(read[..SECTOR], [expected; SECTOR]);
            assert_eq!(read[SECTOR..], [expected + 1; SECTOR]);
        }
    }
}

#[test]
fn compressed_clusters_of_a_backing_image_are_read() {
    let image = Qcow2::new(IoMethod::IoUring);
    let settings = Qcow2Settings {
        cluster_bits: 12,
        size: u64::try_from(content().len()).unwrap(),
        backing: Some((
            image.path().file_name().unwrap().to_str().unwrap().into(),
            "qcow2".to_owned(),
        )),
        ..Qcow2Settings::default()
    };
    let file = File::create_new(image.upper_path()).unwrap();
    let mut writer = Qcow2Writer::new(&file, None, settings);
    writer.write(1, Cluster::Zeros).unwrap();
    writer.finish().unwrap();
    let open = || {
        let opened = kiln_image::Image::open(&image.upper_path(), ImageAccess::ReadOnly);
        let referenced = [image.path(), image.0.0.clone()];
        let opened = opened.unwrap();
        Disk::from_formatted_image(opened, ImageFormat::Qcow2, &referenced, "disk0").unwrap()
    };
    let mut expected = content();
    expected[CLUSTER..2 * CLUSTER].fill(0);
    assert!(read_all(&mut image.start(open())) == expected);

    // With an overlay, the files of the image have other numbers.
    let disk = open().with_overlay(&image.0.overlay(), &[], WhenNew::Create);
    let mut guest = image.start(disk.unwrap());
    write(&mut guest, 0, 0xaa);
    expected[..SECTOR].fill(0xaa);
    assert!(read_all(&mut guest) == expected);
}

#[test]
fn large_reads_of_zeros_and_compressed_clusters_are_complete() {
    // The worker produces the content of these reads itself, and needs several turns for it.
    const MIB: u64 = 1 << 20;
    const LARGE_CLUSTER: usize = 64 << 10;
    let image = Qcow2::new(IoMethod::IoUring);
    let settings = Qcow2Settings {
        cluster_bits: 16,
        size: 12 * MIB,
        ..Qcow2Settings::default()
    };
    let file = File::create_new(image.upper_path()).unwrap();
    let mut writer = Qcow2Writer::new(&file, None, settings);
    for index in 0..96 {
        let cluster = vec![u8::try_from(index).unwrap(); LARGE_CLUSTER];
        writer.write(index, Cluster::Compressed(&cluster)).unwrap();
    }
    writer.finish().unwrap();
    let opened = kiln_image::Image::open(&image.upper_path(), ImageAccess::ReadOnly).unwrap();
    let disk = Disk::from_formatted_image(opened, ImageFormat::Qcow2, &[], "disk0").unwrap();
    let mut guest = image.start(disk);

    let last = (80..96).map(|number| vec![number; LARGE_CLUSTER]);
    let compressed = last.collect::<Vec<_>>().concat();
    let zeros = vec![0; 16 * LARGE_CLUSTER];
    for (first_sector, expected) in [(0, compressed), (6 * MIB / 512, zeros)] {
        let sector: u64 = first_sector;
        guest.write(DATA, &[&[0; 8][..], &sector.to_le_bytes()].concat());
        // Each buffer replaces the content of the previous one.
        let mut writable = vec![(DATA + 0x1000, MIB); 6];
        writable.push((DATA + 0xfff, 1));
        guest.ask(0, &[(DATA, 16)], &writable);
        assert_eq!(guest.answers(0, 1)[0].1, 6 * (1 << 20) + 1);
        assert_eq!(guest.read(DATA + 0xfff, 1), [DONE]);
        assert!(guest.read(DATA + 0x1000, expected.len()) == expected);
    }
}

#[test]
fn writes_to_a_qcow2_disk_go_to_the_overlay() {
    let image = Qcow2::new(IoMethod::SynchronousWrites);
    let before = fs::read(image.path()).unwrap();
    let mut expected = content();
    let mut guest = image.start(image.open_overlaid());
    for sector in (1..250).step_by(7) {
        write(&mut guest, sector, 0xaa);
        let start = usize::try_from(sector).unwrap() * SECTOR;
        expected[start..start + SECTOR].fill(0xaa);
    }
    assert!(read_all(&mut guest) == expected);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    drop(guest);
    assert!(read_all(&mut image.start(image.open_overlaid())) == expected);
    assert!(fs::read(image.path()).unwrap() == before);
}

#[test]
fn forks_share_a_qcow2_image() {
    let image = Qcow2::new(IoMethod::IoUring);
    let mut parent = image.start(image.open_overlaid());
    write(&mut parent, 1, 0xaa);
    let queues = parent.stop();
    let new = |name| NewOverlay::create(&image.0.new_overlay(name)).unwrap();
    // The files that the image refers to are behind the new layer now.
    parent.device.freeze_overlay(new("parent")).unwrap();
    let shared = parent.device.share_disk(Some(new("child"))).unwrap();
    let mut child = image.start(shared);
    parent.resume(queues);
    write(&mut parent, 2, 0xbb);
    write(&mut child, 3, 0xcc);
    let expected = |changes: &[(usize, u8)]| {
        let mut content = content();
        for (sector, value) in changes {
            content[sector * SECTOR..(sector + 1) * SECTOR].fill(*value);
        }
        content
    };
    assert!(read_all(&mut parent) == expected(&[(1, 0xaa), (2, 0xbb)]));
    assert!(read_all(&mut child) == expected(&[(1, 0xaa), (3, 0xcc)]));
}

#[test]
fn a_damaged_cluster_fails_only_its_reads() {
    let image = Qcow2::new(IoMethod::SynchronousWrites);
    let disk = image.open().unwrap();
    let file = File::options().write(true).open(image.path()).unwrap();
    // The first cluster of the disk is the last in the file, before the tables.
    let before = fs::read(image.path()).unwrap();
    let mut guest = image.start(disk);
    let garbage = vec![0xff; before.len() - CLUSTER];
    file.write_all_at(&garbage, 4096).unwrap();
    assert_eq!(ask(&mut guest, READ, 0, 0, 512), (FAILED, 0));
    // The third cluster is in the backing file.
    assert_eq!(ask(&mut guest, READ, 16, 0, 512), (DONE, 513));
    assert_eq!(guest.read(DATA + 0x1000, SECTOR), [16; SECTOR]);
}

#[test]
fn a_qcow2_disk_grows_only_in_its_overlay() {
    let image = Qcow2::new(IoMethod::IoUring);
    let guest = image.start(image.open().unwrap());
    let size = ByteSize::from_kib(256);
    let error = guest.device.resize(size).unwrap_err().to_string();
    assert_eq!(error, "the file has a size of 128KiB, not 256KiB");
    drop(guest);
    let mut guest = image.start(image.open_overlaid());
    guest.device.resize(size).unwrap();
    assert!(read_all(&mut guest) == content());
    assert_eq!(ask(&mut guest, READ, 511, 0, 512), (DONE, 513));
    assert_eq!(guest.read(DATA + 0x1000, SECTOR), [0; SECTOR]);
}

#[test]
fn a_backing_file_must_be_named_and_unused() {
    let image = Qcow2::new(IoMethod::IoUring);
    let open = |referenced: &[PathBuf]| image.open_with(referenced).unwrap_err().to_string();
    assert!(open(&[]).contains("`referenced_files`"));
    let missing = PathBuf::from("/missing");
    assert!(open(&[missing]).starts_with("cannot use the referenced file /missing: "));
    let writer = image.0.open(ImageAccess::ReadWrite).unwrap();
    let error = image.open().unwrap_err();
    let is_in_use = matches!(
        &error,
        DiskError::ReferencedFile { source, .. } if matches!(**source, ImageError::InUse)
    );
    assert!(is_in_use, "{error}");
    drop(writer);
    image.open().unwrap();
}

#[test]
fn only_a_raw_disk_has_a_suggested_format() {
    let image = Qcow2::new(IoMethod::IoUring);
    assert_eq!(image.open().unwrap().format_suggested_by_content(), None);
    let raw = Disk::open(&image.path(), ImageAccess::ReadOnly, "disk0").unwrap();
    assert_eq!(raw.format_suggested_by_content(), Some(ImageFormat::Qcow2));
    let raw = image.0.open(ImageAccess::ReadOnly).unwrap();
    assert_eq!(raw.format_suggested_by_content(), None);
}

/// The worker must decode compressed clusters itself, whatever serves the other requests.
#[cfg(target_os = "linux")]
#[test]
fn compressed_clusters_affect_the_method_of_a_disk() {
    let image = Qcow2::new(IoMethod::IoUring);
    let method = |disk: &Disk| IoMethod::of_disk(disk, &rings());
    let raw = image.0.open(ImageAccess::ReadOnly).unwrap();
    assert_eq!(method(&raw), IoMethod::IoUring);
    drop(raw);
    let formatted = image.open().unwrap();
    assert_eq!(method(&formatted), IoMethod::SynchronousWrites);
}

#[test]
fn an_image_is_converted_to_a_raw_file() {
    let image = Qcow2::new(IoMethod::IoUring);
    let raw = image.0.0.with_extension("raw");
    let referenced = [image.0.0.clone()];
    let convert = |is_wanted: bool| {
        let format = ImageFormat::Qcow2;
        convert_image(&image.path(), format, &referenced, &raw, || is_wanted)
    };
    convert(false).unwrap_err();
    assert!(!raw.exists());
    convert(true).unwrap();
    assert!(fs::read(&raw).unwrap() == content());
    // An existing file is not overwritten.
    let error = convert(true).unwrap_err();
    assert!(matches!(error, DiskError::Create { .. }), "{error}");
    assert!(raw.exists());
}

#[test]
fn a_conversion_writes_to_a_directory_that_it_cannot_read() {
    let image = Qcow2::new(IoMethod::IoUring);
    let directory = TestDirectory::new("unreadable");
    let raw = directory.join("disk.raw");
    let referenced = [image.0.0.clone()];
    let format = ImageFormat::Qcow2;
    // This process can create files in the directory, but cannot open it for a sync.
    fs::set_permissions(&*directory, Permissions::from_mode(0o300)).unwrap();
    let converted = convert_image(&image.path(), format, &referenced, &raw, || true);
    // The removal of the directory requires the permission.
    fs::set_permissions(&*directory, Permissions::from_mode(0o700)).unwrap();
    converted.unwrap();
    assert!(fs::read(&raw).unwrap() == content());
}
