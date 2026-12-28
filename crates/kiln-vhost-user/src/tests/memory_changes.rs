//! Tests of guest memory that changes while the back end serves the queues.

use std::fs::File;
use std::os::unix::fs::FileExt;

use kiln_memory::{AttachedFile, FileAccess, FileToAttach, GuestMemory};
use kiln_units::ByteSize;
use rustix::fs::{MemfdFlags, memfd_create};

use super::*;
use crate::memory_updates::{MemoryUpdates, Progress};

/// Returns a time after which a test fails.
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

/// Attaches the image of a pmem device to guest memory.
fn attach(memory: &GuestMemory) -> (File, AttachedFile) {
    let size = ByteSize::from_mib(2);
    let image = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    image.set_len(size.as_u64()).unwrap();
    let file = FileToAttach {
        file: &image,
        size,
        access: FileAccess::ReadWrite,
        start: None,
    };
    let attached = memory.attach_files(&[file]).unwrap().pop().unwrap();
    (image, attached)
}

/// Has an entropy source fill the start of an image.
fn fill(device: &mut DeviceUnderTest<VhostUser>, attached: &AttachedFile) {
    let start = attached.range().start.as_u64();
    device.ask(0, &[], &[(start, 64)]);
    assert_eq!(device.answers(0, 1)[0].1, 64);
}

/// Returns the first bytes of an image.
fn content(image: &File) -> [u8; 64] {
    let mut content = [0; 64];
    image.read_exact_at(&mut content, 0).unwrap();
    content
}

#[test]
fn a_running_back_end_receives_a_new_image() {
    let path = socket("new-image");
    let back_end = TestBackEnd::start(&path, Service::Entropy(0x5a), FEATURES);
    let mut device = start(path, DeviceKind::Entropy);
    device.ask(0, &[], &[(DATA, 64)]);
    device.answers(0, 1);

    let (image, attached) = attach(&device.memory);
    let update = device.device.update_memory();
    update.wait_until(deadline()).unwrap();
    fill(&mut device, &attached);
    assert_eq!(content(&image), [0x5a; 64]);

    // The queues continue after the removal of the image.
    device.memory.detach_file(&attached);
    let update = device.device.update_memory();
    update.wait_until(deadline()).unwrap();
    device.ask(0, &[], &[(DATA, 64)]);
    device.answers(0, 1);
    assert_eq!(back_end.connection_count(), 1);
}

#[test]
fn a_lost_back_end_does_not_delay_a_change() {
    let path = socket("image-loss");
    let back_end = TestBackEnd::start(&path, Service::Entropy(1), FEATURES);
    let mut device = start(path.clone(), DeviceKind::Entropy);
    device.ask(0, &[], &[(DATA, 64)]);
    device.answers(0, 1);
    drop(back_end);

    let (image, attached) = attach(&device.memory);
    let update = device.device.update_memory();
    update.wait_until(deadline()).unwrap();
    let _back_end = TestBackEnd::start(&path, Service::Entropy(2), FEATURES);
    fill(&mut device, &attached);
    assert_eq!(content(&image), [2; 64]);
}

#[test]
fn a_back_end_receives_a_change_at_the_next_start() {
    let path = socket("image-rest");
    let _back_end = TestBackEnd::start(&path, Service::Entropy(3), FEATURES);
    let mut device = start(path, DeviceKind::Entropy);
    device.ask(0, &[], &[(DATA, 64)]);
    device.answers(0, 1);
    let queues = device.stop();

    let (image, attached) = attach(&device.memory);
    let update = device.device.update_memory();
    update.wait_until(Instant::now()).unwrap();
    device.resume(queues);
    fill(&mut device, &attached);
    assert_eq!(content(&image), [3; 64]);
}

#[test]
fn the_wait_for_a_silent_back_end_is_limited() {
    let updates = MemoryUpdates::default();
    updates.report(Progress::Used(updates.newest().version));
    updates.wait_until(Instant::now()).unwrap();
    updates.announce();
    for progress in [Progress::Used(0), Progress::Sending] {
        updates.report(progress);
        let deadline = Instant::now() + Duration::from_millis(10);
        let error = updates.wait_until(deadline).unwrap_err();
        assert!(matches!(error, BackEndError::Timeout { .. }), "{error}");
        assert!(Instant::now() >= deadline);
    }
    updates.report(Progress::Used(updates.newest().version));
    updates.wait_until(Instant::now()).unwrap();
}
