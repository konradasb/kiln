//! Tests of disks that a VM sends to a process that did not inherit them.

use super::forks::{begin_flush, content_with, flushed, settler_of, start};
use super::formatted_images::Qcow2;
use super::overlays::{read_all, write};
use super::*;
use crate::DiskParts;

/// Returns the disk that another process would create.
fn sent(disk: Disk) -> Disk {
    let parts = disk.to_parts().unwrap();
    // The process that has created the disk closes its files.
    drop(disk);
    assert_eq!(parts.files.len(), parts.description.file_count());
    Disk::from_parts(parts, None, &[]).unwrap()
}

#[test]
fn a_child_uses_a_layer_before_it_is_durable() {
    let image = Image::new();
    let mut parent = image.start_overlaid(FEATURE_FLUSH);
    // The guest does not flush these writes, so the map of the overlay is only in memory.
    write(&mut parent, 1, 0xaa);
    write(&mut parent, 2, 0xaa);
    let queues = parent.stop();
    let new = image.create_overlay("parent");
    let settler = settler_of(parent.device.freeze_overlay(new).unwrap());
    let shared = parent
        .device
        .share_disk(Some(image.create_overlay("child")));
    let mut child = start(sent(shared.unwrap()));
    parent.resume(queues);

    write(&mut parent, 2, 0xbb);
    write(&mut child, 1, 0xcc);
    assert!(read_all(&mut parent) == content_with(&[(1, 0xaa), (2, 0xbb)]));
    assert!(read_all(&mut child) == content_with(&[(1, 0xcc), (2, 0xaa)]));
    // A flush of the child waits for the layer.
    begin_flush(&mut child);
    assert_eq!(flushed(&child), 0xff);
    settler.run(WhenFull::Fail).unwrap();
    assert_eq!(child.answers(0, 1)[0].1, 1);
    assert_eq!(flushed(&child), DONE);

    // The files stay locked for as long as one of the VMs uses them.
    drop(parent);
    image.open(ImageAccess::ReadWrite).unwrap_err();
    drop(child);
    image.open(ImageAccess::ReadWrite).unwrap();
}

#[test]
fn a_disk_without_an_overlay_can_be_sent() {
    let image = Image::new();
    let parent = image.start(ImageAccess::ReadOnly, 0);
    let mut child = start(sent(parent.device.share_disk(None).unwrap()));
    assert!(read_all(&mut child) == content());
}

#[test]
fn an_image_with_a_backing_file_can_be_sent() {
    let image = Qcow2::on(Image::new());
    let parts = image.open().unwrap().to_parts().unwrap();
    let raw = [image.0.0.clone()];
    let format = Some(ImageFormat::Qcow2);
    let mut child = image.start(Disk::from_parts(parts, format, &raw).unwrap());
    assert!(read_all(&mut child) == content());
    let parts = image.open().unwrap().to_parts().unwrap();
    let error = Disk::from_parts(parts, format, &[]).unwrap_err();
    assert!(matches!(error, DiskError::MissingParts), "{error}");
}

#[test]
fn a_disk_that_the_guest_writes_to_is_not_sent() {
    let image = Image::new();
    let disk = image.open(ImageAccess::ReadWrite).unwrap();
    assert!(matches!(disk.to_parts(), Err(DiskError::NotShareable)));
}

#[test]
fn a_missing_part_is_an_error() {
    let image = Image::new();
    let overlaid = image.start_overlaid(0);
    let _queues = overlaid.stop();
    let shared = overlaid
        .device
        .share_disk(Some(image.create_overlay("child")));
    let shared = shared.unwrap();
    let without = |remove: &dyn Fn(&mut DiskParts)| {
        let mut parts = shared.to_parts().unwrap();
        remove(&mut parts);
        Disk::from_parts(parts, None, &[]).unwrap_err()
    };
    without(&|parts| drop(parts.files.pop()));
    without(&|parts| parts.layers.clear());
    // Both descriptors of the overlay are read-only.
    without(&|parts| parts.files[1] = parts.files[2].try_clone().unwrap());
}
