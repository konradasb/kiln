//! Tests of the operations for writes that must be durable at completion.

use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_overlay::WhenNew;
use kiln_virtio::{Buffer, Driver, Queue};

use super::*;
use crate::request::{Demand, Located, Request, Status};
use crate::ring::Operation;

/// Returns a write of the first sector, after the determination of its location.
fn located_write(disk: &Disk, is_write_through: bool) -> Request {
    let ram = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_mib(1),
    };
    let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
    let mut driver = Driver::new(&memory, GuestAddress::new(0x1000), 8);
    let mut queue = Queue::new(memory.clone(), &driver.queue_state(false)).unwrap();
    let buffer = |address, size| Buffer {
        address: GuestAddress::new(address),
        size: ByteSize::from_bytes(size),
    };
    memory
        .write(GuestAddress::new(0x8000), &WRITE.to_le_bytes())
        .unwrap();
    let readable = [buffer(0x8000, 16), buffer(0x9000, 512)];
    driver.add(&readable, &[buffer(0xa000, 1)]).unwrap();
    let chain = queue.pop().unwrap().unwrap();
    let demand = Demand::new(&memory, chain, disk, is_write_through).unwrap();
    let Demand::Submit(mut request) = demand else {
        panic!("the request is complete");
    };
    let mut bytes_left = ByteSize::ZERO;
    let located = match disk.overlay() {
        None => request.locate(None, &memory, &mut bytes_left),
        Some(overlay) => overlay
            .with_state(|overlay| request.locate(Some(overlay), &memory, &mut bytes_left))
            .unwrap(),
    };
    assert_eq!(located.unwrap(), Located::InFile);
    request
}

/// Returns whether the kernel has to make this write durable.
fn is_durable(request: &Request) -> bool {
    match request.operation() {
        Ok(Operation::Write { is_durable, .. }) => is_durable,
        other => panic!("{other:?}"),
    }
}

/// Without the flush feature, the driver relies on this after each completed write.
#[test]
fn a_durable_write_to_a_raw_disk_is_one_operation() {
    let image = Image::new();
    let disk = image.open(ImageAccess::ReadWrite).unwrap();
    for is_write_through in [false, true] {
        let request = located_write(&disk, is_write_through);
        assert_eq!(is_durable(&request), is_write_through);
    }
}

/// The data is useless without the map, and a commit makes both durable.
#[test]
fn a_durable_write_to_an_overlay_waits_for_a_commit() {
    let image = Image::new();
    let base = image.open(ImageAccess::ReadOnly).unwrap();
    let disk = base.with_overlay(&image.overlay(), &[], WhenNew::Create);
    let disk = disk.unwrap();
    for is_write_through in [false, true] {
        let request = located_write(&disk, is_write_through);
        assert!(!is_durable(&request));
        assert_eq!(request.is_durable_write(), is_write_through);
    }
}

/// A driver sends no more requests of a kind that is unsupported.
#[test]
fn an_error_of_a_write_does_not_mean_that_writes_are_unsupported() {
    let image = Image::new();
    let disk = image.open(ImageAccess::ReadWrite).unwrap();
    let request = located_write(&disk, false);
    for error in [libc::EINVAL, libc::EOPNOTSUPP, libc::EIO] {
        let error = io::Error::from_raw_os_error(error);
        assert_eq!(request.status_of(&error), Status::Failed);
    }
}
