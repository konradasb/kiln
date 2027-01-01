//! Tests of the features and the configuration registers.

use super::*;

#[test]
fn a_disk_offers_only_the_features_that_it_supports() {
    let common = FEATURE_MAX_SEGMENTS | FEATURE_FLUSH;
    let writable = common | FEATURE_DISCARD | FEATURE_WRITE_ZEROES;
    let image = Image::new();
    for (access, queue_count, features) in [
        (ImageAccess::ReadOnly, 1, common | FEATURE_READ_ONLY),
        (ImageAccess::ReadWrite, 1, writable),
        (ImageAccess::ReadWrite, 2, writable | FEATURE_SEVERAL_QUEUES),
    ] {
        let worker = Arc::new(Worker::start("test").unwrap());
        let block = Block::new(
            vec![worker; queue_count],
            image.open(access).unwrap(),
            IoMethod::Synchronous,
            rings(),
            RateLimits::default(),
        );
        assert_eq!(block.unwrap().features(), features);
    }
}

#[test]
fn the_registers_end_with_those_of_the_offered_features() {
    let guest = Image::new().start(ImageAccess::ReadOnly, 0);
    let size = |features| guest.device.readable_registers(features);
    // The offsets are those of the virtio specification.
    assert_eq!(size(FEATURE_MAX_SEGMENTS | FEATURE_SEVERAL_QUEUES), 36);
    for features in [FEATURE_DISCARD, FEATURE_WRITE_ZEROES] {
        assert_eq!(size(features), 64);
    }
}

#[test]
fn the_guest_reads_the_configuration_and_the_serial_number() {
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadOnly, FEATURE_FLUSH);
    let mut configuration = [0; 16];
    guest.device.read_configuration(0, &mut configuration);
    assert_eq!(configuration[..8], 256_u64.to_le_bytes());
    assert_eq!(configuration[12..], 254_u32.to_le_bytes());
    guest.write(DATA + 0x1000, &[0xff; 24]);
    assert_eq!(ask(&mut guest, READ_ID, 0, 0, 24), (DONE, 21));
    let expected = [&b"disk0"[..], &[0; 15], &[0xff; 4]].concat();
    assert_eq!(guest.read(DATA + 0x1000, 24), expected);
    assert_eq!(ask(&mut guest, READ_ID, 0, 0, 2), (DONE, 3));
}
