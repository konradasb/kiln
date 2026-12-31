//! Disks without `io_uring`, whose requests the worker executes with synchronous system calls.

use super::*;

#[test]
fn large_requests_need_several_turns() {
    // More than the worker copies in one turn, and more than one write.
    const SECTORS: usize = SECTOR_COUNT - 8;
    const COUNT: u64 = 16;
    const SIZE: u64 = 0x1_f000;
    let slot = |number: u64| DATA + number * 0x4_0000;
    let image = Image::with_method(IoMethod::Synchronous);
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let data: Vec<_> = (0_u8..=250).cycle().take(SECTORS * SECTOR).collect();
    for (kind, address) in [(WRITE, slot(0)), (READ, slot(1))] {
        guest.write(slot(0) + 0x1000, &data);
        for _ in 0..COUNT {
            guest.write(
                address,
                &[kind.to_le_bytes(), [0; 4], [4, 0, 0, 0], [0; 4]].concat(),
            );
            let (header, body) = ((address, 16), (address + 0x1000, SIZE));
            let status = (address + 0xfff, 1);
            match kind {
                READ => guest.ask(0, &[header], &[body, status]),
                _ => guest.ask(0, &[header, body], &[status]),
            };
        }
        guest.answers(0, usize::try_from(COUNT).unwrap());
        assert_eq!(guest.read(address + 0xfff, 1), [DONE]);
    }
    assert!(guest.read(slot(1) + 0x1000, data.len()) == data);
    let mut expected = content();
    expected[4 * SECTOR..(4 + SECTORS) * SECTOR].copy_from_slice(&data);
    assert!(fs::read(&image.0).unwrap() == expected);
}

#[test]
fn a_file_error_fails_only_its_request() {
    let image = Image::with_method(IoMethod::Synchronous);
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let file = File::options().write(true).open(&image.0).unwrap();
    file.set_len(512).unwrap();
    assert_eq!(ask(&mut guest, READ, 1, 0, 512).0, FAILED);
    assert_eq!(ask(&mut guest, READ, 0, 0, 512).0, DONE);
}

#[test]
fn a_forked_disk_uses_the_same_method() {
    let image = Image::with_method(IoMethod::Synchronous);
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    overlays::write(&mut guest, 1, 0xaa);
    let queues = guest.stop();
    let new = NewOverlay::create(&image.new_overlay("upper")).unwrap();
    let outcome = guest.device.freeze_overlay(new).unwrap();
    assert_eq!(guest.device.storage().method, IoMethod::Synchronous);
    guest.resume(queues);
    let FreezeOutcome::Frozen {
        settler: Some(settler),
    } = outcome
    else {
        unreachable!("the overlay is not empty");
    };
    settler.run(WhenFull::Fail).unwrap();
    overlays::write(&mut guest, 2, 0xbb);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    let mut expected = content();
    expected[SECTOR..2 * SECTOR].fill(0xaa);
    expected[2 * SECTOR..3 * SECTOR].fill(0xbb);
    assert!(overlays::read_all(&mut guest) == expected);
}
