use std::os::unix::net::UnixDatagram;
use std::sync::Arc;

use rustix::fs::{MemfdFlags, memfd_create};
use rustix::io::{pread, pwrite};

use super::*;
use crate::{Backing, RamRange};

fn memory() -> GuestMemory {
    let ram = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_mib(1),
    };
    GuestMemory::new(&[ram], Backing::Memfd).unwrap()
}

#[test]
fn a_position_in_a_file_can_be_read_and_written() {
    let memory = memory();
    let file = memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap();
    let mut buffers = IoBuffers::new(memory.clone());
    for (address, size) in [(0x1000, 3), (0x3000, 4)] {
        add(&mut buffers, address, size).unwrap();
    }
    memory
        .write_bytes(GuestAddress::new(0x1000), b"abc")
        .unwrap();
    memory
        .write_bytes(GuestAddress::new(0x3000), b"defg")
        .unwrap();
    let size = buffers.write_to_position(&file, 2).unwrap();
    assert_eq!(size, ByteSize::from_bytes(7));
    let size = buffers.read_from_position(&file, 4).unwrap();
    assert_eq!(size, ByteSize::from_bytes(5));
    let mut bytes = Vec::new();
    buffers.append_to(ByteSize::ZERO, &mut bytes).unwrap();
    assert_eq!(bytes, b"cdefgfg");
    let error = buffers.read_from_position(&file, u64::MAX).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
}

#[test]
fn a_short_list_leaves_the_other_buffers_unchanged() {
    let memory = memory();
    let mut buffers = IoBuffers::new(memory.clone());
    for address in [0x1000, 0x2000, 0x3000] {
        add(&mut buffers, address, 2).unwrap();
    }
    // The first buffer is only removed, so its element is still in the list.
    buffers.remove_front(1);
    let file = memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap();
    pwrite(&file, b"abcdef", 0).unwrap();
    let mut overflow = [0; 8];
    let size = buffers.read_into_first(1, &file, &mut overflow).unwrap();
    assert_eq!(
        (size, &overflow[..4]),
        (ByteSize::from_bytes(6), &b"cdef"[..])
    );
    let mut bytes = Vec::new();
    buffers.append_to(ByteSize::ZERO, &mut bytes).unwrap();
    assert_eq!(bytes, *b"ab\0\0");
    // The head replaces the removed buffer.
    let copy = memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap();
    let written = buffers.write_after(b"head", &copy).unwrap();
    assert_eq!(written, ByteSize::from_bytes(8));
    let mut content = [0; 8];
    pread(&copy, &mut content, 0).unwrap();
    assert_eq!(&content, b"headab\0\0");
    buffers.remove_front(5);
    assert_eq!(buffers.vectors().len(), 0);
    add(&mut buffers, 0x4000, 2).unwrap();
    assert_eq!(buffers.vectors().len(), 1);
}

#[test]
fn content_is_copied_across_buffers() {
    let mut buffers = IoBuffers::new(memory());
    for (address, size) in [(0x5000, 0), (0x1000, 3), (0x3000, 4)] {
        add(&mut buffers, address, size).unwrap();
    }
    assert_eq!(buffers.size(), ByteSize::from_bytes(7));
    let mut overflow = [0; 2];
    let size = buffers.fill_from(b"0123456789", &mut overflow).unwrap();
    assert_eq!((size, &overflow), (ByteSize::from_bytes(10), b"78"));
    for skipped in 0..=8 {
        let mut bytes = b"x".to_vec();
        let size = ByteSize::from_usize(skipped);
        buffers.append_to(size, &mut bytes).unwrap();
        assert_eq!(bytes[1..], b"0123456"[skipped.min(7)..]);
    }
    for size in 0..=7 {
        let mut bytes = vec![0; size];
        buffers.read_front(&mut bytes).unwrap();
        assert_eq!(bytes, b"0123456"[..size]);
    }
    let size = buffers.fill_from(b"ab", &mut overflow).unwrap();
    assert_eq!((size, &overflow), (ByteSize::from_bytes(2), b"78"));
}

fn add(buffers: &mut IoBuffers, address: u64, size: u64) -> Result<(), MemoryError> {
    buffers.push(GuestAddress::new(address), ByteSize::from_bytes(size))
}

#[test]
fn data_fills_the_buffers_and_then_the_overflow() {
    let memory = memory();
    let (near, far) = UnixDatagram::pair().unwrap();
    let mut buffers = IoBuffers::new(memory.clone());
    add(&mut buffers, 0x2000, 3).unwrap();
    add(&mut buffers, 0x1000, 2).unwrap();
    far.send(b"abcdefg").unwrap();
    let mut overflow = [0; 4];
    let size = buffers.read_from(&near, &mut overflow).unwrap();
    assert_eq!(size, ByteSize::from_bytes(7));
    assert_eq!(&overflow, b"fg\0\0");
    let mut bytes = [0; 4];
    memory
        .read_bytes(GuestAddress::new(0x2000), &mut bytes)
        .unwrap();
    assert_eq!(&bytes, b"abc\0");

    assert_eq!(buffers.write_to(&near).unwrap(), ByteSize::from_bytes(5));
    let mut received = [0; 16];
    assert_eq!(far.recv(&mut received).unwrap(), 5);
    assert_eq!(&received[..5], b"abcde");
}

#[test]
fn a_header_can_precede_the_buffers() {
    let memory = memory();
    memory.write_bytes(GuestAddress::new(0), b"xyz").unwrap();
    let (near, far) = UnixDatagram::pair().unwrap();
    let mut buffers = IoBuffers::new(memory);
    for address in 0..3 {
        add(&mut buffers, address, 1).unwrap();
    }
    buffers.remove_front(1);
    let mut received = [0; 8];
    for _ in 0..2 {
        let size = buffers.write_after(b"head", &near).unwrap();
        assert_eq!(size, ByteSize::from_bytes(6));
        assert_eq!(far.recv(&mut received).unwrap(), 6);
        assert_eq!(&received[..6], b"headyz");
    }
    assert_eq!(buffers.vectors().len(), 2);
}

#[test]
fn a_header_is_received_together_with_the_buffers() {
    let memory = memory();
    let (near, far) = UnixDatagram::pair().unwrap();
    let mut buffers = IoBuffers::new(memory.clone());
    for address in [0x1000, 0x2000, 0x3000] {
        add(&mut buffers, address, 2).unwrap();
    }
    buffers.remove_front(1);
    let mut header = [0; 4];
    for (message, expected) in [
        (&b"headabcd"[..], b"ab"),
        (b"HE", b"ab"),
        (b"headAB", b"AB"),
    ] {
        far.send(message).unwrap();
        let size = buffers.read_after(&mut header, &near).unwrap();
        assert_eq!(size, ByteSize::from_usize(message.len()));
        assert_eq!(header[..2], message[..2]);
        let address = GuestAddress::new(0x2000);
        assert_eq!(&memory.read::<[u8; 2]>(address).unwrap(), expected);
    }
    let address = GuestAddress::new(0x3000);
    assert_eq!(&memory.read::<[u8; 2]>(address).unwrap(), b"cd");
}

#[test]
fn lost_memory_is_never_written_to_a_file() {
    let memory = memory();
    let (near, far) = UnixDatagram::pair().unwrap();
    far.set_nonblocking(true).unwrap();
    let mut buffers = IoBuffers::new(memory.clone());
    add(&mut buffers, 0x1ffe, 0x1004).unwrap();
    // Withheld memory is not a loss: every reader blocks until it has the correct content.
    memory.declare_withheld();
    assert!(buffers.write_to(&near).is_ok());
    assert_eq!(far.recv(&mut [0; 16]).unwrap(), 16);
    let cause = MemoryError::OutOfBounds {
        address: GuestAddress::new(0),
        size: ByteSize::ZERO,
    };
    memory.declare_lost(Arc::new(cause));
    assert!(buffers.write_to(&near).is_err());
    assert!(far.recv(&mut [0; 16]).is_err());
    // Another VM uses this memory.
    memory.declare_whole();
    assert!(buffers.write_to(&near).is_ok());
}

#[test]
fn removed_buffers_are_not_used() {
    let (near, far) = UnixDatagram::pair().unwrap();
    let memory = memory();
    memory
        .write_bytes(GuestAddress::new(0), b"0123456789")
        .unwrap();
    let mut buffers = IoBuffers::new(memory);
    let mut received = [0; 16];
    // Buffers of one byte each pass through a list of three.
    add(&mut buffers, 0, 1).unwrap();
    add(&mut buffers, 1, 1).unwrap();
    for next in 2..10 {
        add(&mut buffers, next, 1).unwrap();
        buffers.write_to(&near).unwrap();
        assert_eq!(far.recv(&mut received).unwrap(), 3);
        assert_eq!(received[2], b"0123456789"[usize::try_from(next).unwrap()]);
        buffers.remove_front(1);
    }
    buffers.remove_front(5);
    assert_eq!(buffers.vectors().len(), 0);
}

#[test]
fn a_cleared_list_can_be_filled_again() {
    let mut buffers = IoBuffers::new(memory());
    for address in 0..3 {
        add(&mut buffers, address, 1).unwrap();
    }
    buffers.remove_front(1);
    buffers.clear();
    add(&mut buffers, 3, 1).unwrap();
    assert_eq!(buffers.size(), ByteSize::from_bytes(1));
}

#[test]
fn a_partial_transfer_can_continue() {
    let (near, far) = UnixDatagram::pair().unwrap();
    let memory = memory();
    memory.write_bytes(GuestAddress::new(0), b"abcdef").unwrap();
    for done in 0..=6 {
        let mut buffers = IoBuffers::new(memory.clone());
        for (address, size) in [(0, 2), (2, 1), (3, 3)] {
            add(&mut buffers, address, size).unwrap();
        }
        buffers.advance(ByteSize::from_usize(done));
        assert_eq!(buffers.size(), ByteSize::from_usize(6 - done));
        if done == 6 {
            assert_eq!(buffers.vectors().len(), 0);
            break;
        }
        let sent = buffers.write_to(&near).unwrap();
        let mut received = [0; 8];
        assert_eq!(far.recv(&mut received).unwrap(), sent.as_usize());
        assert_eq!(&received[..6 - done], &b"abcdef"[done..]);
    }
}

#[test]
fn positions_beyond_the_memory_are_refused() {
    let mut buffers = IoBuffers::new(memory());
    let end = 1 << 20;
    buffers.push_part_of_whole_file(end - 1..end).unwrap();
    for positions in [end - 1..end + 1, end..end + 1, u64::MAX - 1..u64::MAX] {
        buffers.push_part_of_whole_file(positions).unwrap_err();
    }
}

#[test]
fn only_written_pages_are_marked() {
    let memory = memory();
    let (near, far) = UnixDatagram::pair().unwrap();
    let mut buffers = IoBuffers::new(memory.clone());
    for page in [2, 4, 6] {
        add(&mut buffers, page * 0x1000, 0x1000).unwrap();
    }
    memory.track_written_pages();
    far.send(&[1; 0x1001]).unwrap();
    buffers.read_from(&near, &mut []).unwrap();
    assert_eq!(memory.take_written_pages()[0].pages[0], 0b1_0100);
}

#[test]
fn every_read_from_a_file_marks_its_pages() {
    let memory = memory();
    let mut buffers = IoBuffers::new(memory.clone());
    for page in [2, 4, 6] {
        add(&mut buffers, page * 0x1000, 0x1000).unwrap();
    }
    let file = memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap();
    pwrite(&file, &[1; 0x1001], 0).unwrap();
    memory.track_written_pages();
    let written = || memory.take_written_pages()[0].pages[0];
    buffers.read_from_position(&file, 0).unwrap();
    assert_eq!(written(), 0b1_0100);
    // The content of the header is not in guest memory.
    buffers.read_after(&mut [0; 1], &file).unwrap();
    assert_eq!(written(), 0b100);
}

#[test]
fn a_buffer_outside_ram_is_refused() {
    let mut buffers = IoBuffers::new(memory());
    assert!(add(&mut buffers, 0xf_ffff, 2).is_err());
    assert_eq!(buffers.vectors().len(), 0);
}
