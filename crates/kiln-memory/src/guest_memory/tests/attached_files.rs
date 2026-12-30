//! Tests of files that the guest accesses as memory.

use std::os::unix::fs::FileExt;

use rustix::event::{EventfdFlags, eventfd};
use rustix::fs::{MemfdFlags, memfd_create};

use super::*;
use crate::IoBuffers;

/// The address of the first attached file. The next one is 1 GiB behind it.
const FIRST: u64 = 5 << 30;

/// The address of the second attached file.
const SECOND: u64 = 6 << 30;

/// Returns a file of this size, which starts with "file".
fn file(size: ByteSize) -> File {
    let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    file.set_len(size.as_u64()).unwrap();
    file.write_all_at(b"file", 0).unwrap();
    file
}

fn attach(
    memory: &GuestMemory,
    files: &[(&File, FileAccess)],
) -> Result<Vec<AttachedFile>, MemoryError> {
    let files = files.iter().map(|(file, access)| FileToAttach {
        file,
        size: ByteSize::from_bytes(file.metadata().unwrap().len()),
        access: *access,
        start: None,
    });
    memory.attach_files(&files.collect::<Vec<_>>())
}

fn read(memory: &GuestMemory, address: u64) -> Result<[u8; 4], MemoryError> {
    memory.read(GuestAddress::new(address))
}

#[test]
fn a_write_to_an_attached_file_reaches_the_file_unless_it_is_read_only() {
    let memory = memory();
    let (writable, read_only) = (file(ByteSize::from_mib(4)), file(ByteSize::from_kib(5)));
    let files = [
        (&writable, FileAccess::ReadWrite),
        (&read_only, FileAccess::ReadOnly),
    ];
    attach(&memory, &files).unwrap();
    let found = memory.attached_files();
    let expected = [
        (FIRST, ByteSize::from_mib(4), FileAccess::ReadWrite),
        (SECOND, ByteSize::from_mib(2), FileAccess::ReadOnly),
    ];
    for (file, expected) in found.iter().zip(expected) {
        let range = file.range();
        assert_eq!((range.start.as_u64(), range.size, file.access()), expected);
        assert_eq!(file.host_range().unwrap().size(), range.size);
    }
    assert_eq!(found.len(), expected.len());

    memory.track_written_pages();
    assert_eq!(read(&memory, FIRST).unwrap(), *b"file");
    let last = FIRST + (4 << 20) - 4;
    memory.write(GuestAddress::new(last), b"last").unwrap();
    let mut content = [0; 4];
    writable.read_exact_at(&mut content, last - FIRST).unwrap();
    assert_eq!(content, *b"last");

    assert_eq!(read(&memory, SECOND).unwrap(), *b"file");
    // Zeros follow the file up to 2 MiB.
    for address in [SECOND + 0x1400, SECOND + 0x2000, SECOND + (2 << 20) - 4] {
        assert_eq!(read(&memory, address).unwrap(), [0; 4]);
    }
    let start = GuestAddress::new(SECOND);
    assert!(memory.write(start, b"lost").is_err());
    for outside in [FIRST - 4, last + 1, SECOND + (2 << 20) - 3, u64::MAX] {
        assert!(read(&memory, outside).is_err(), "{outside:#x}");
    }
    let written = memory.take_written_pages();
    assert!(written.iter().all(|written| written.pages == [0]));
}

#[test]
fn an_attached_file_is_not_ram() {
    let memory = memory();
    let file = file(ByteSize::from_mib(2));
    attach(&memory, &[(&file, FileAccess::ReadWrite)]).unwrap();
    let ram = GuestMemory::new(&LAYOUT, Backing::Private).unwrap();
    assert_eq!(memory.whole_file_size(), ram.whole_file_size());
    assert_eq!(memory.regions().count(), LAYOUT.len());
    // Virtqueues cannot be in a file.
    let start = GuestAddress::new(FIRST);
    assert!(memory.load_acquire(start).is_err());
    assert!(memory.store_release(start, 1).is_err());
    let size = ByteSize::from_kib(4);
    assert!(memory.writable_host_range(start, size).is_err());
    assert!(memory.host_range(start, size).is_err());
    let range = RamRange {
        start,
        size: ByteSize::from_kib(4),
    };
    assert!(memory.forget(range).is_err());
    memory.clear().unwrap();
    assert_eq!(read(&memory, FIRST).unwrap(), *b"file");
}

#[test]
fn a_writable_file_without_whole_units_is_refused() {
    let file = file(ByteSize::from_mib(3));
    let refused = attach(&memory(), &[(&file, FileAccess::ReadWrite)]);
    assert!(matches!(refused, Err(MemoryError::Host { .. })));
    // A refused file leaves none of the others.
    let memory = memory();
    let both = [
        (&file, FileAccess::ReadOnly),
        (&file, FileAccess::ReadWrite),
    ];
    assert!(attach(&memory, &both).is_err());
    assert!(memory.attached_files().is_empty());
    assert!(!memory.has_files_to_check());
}

#[test]
fn files_are_attached_and_detached_at_any_time() {
    let memory = memory();
    let file = file(ByteSize::from_mib(2));
    let one = [(&file, FileAccess::ReadWrite)];
    let first = attach(&memory, &one).unwrap().remove(0);
    let second = attach(&memory, &one).unwrap().remove(0);
    assert_eq!(second.range().start.as_u64(), SECOND);

    memory.detach_file(&first);
    assert!(read(&memory, FIRST).is_err());
    assert_eq!(read(&memory, SECOND).unwrap(), *b"file");
    // The next file uses the free addresses. The order of the files is that of their attachment.
    let third = attach(&memory, &one).unwrap().remove(0);
    assert_eq!(third.range(), first.range());
    assert!(!third.is_same(&first));
    let files = memory.attached_files();
    assert!(files[0].is_same(&second) && files[1].is_same(&third));
    // The first file has the same addresses, but is no longer attached.
    memory.detach_file(&first);
    assert_eq!(memory.attached_files().len(), 2);

    memory.detach_file(&second);
    memory.detach_file(&third);
    assert!(memory.attached_files().is_empty());
    assert!(!memory.has_files_to_check());
}

#[test]
fn a_requested_address_must_be_free_and_behind_the_ram() {
    let memory = memory();
    let file = file(ByteSize::from_mib(2));
    let attach_at = |start| {
        memory.attach_files(&[FileToAttach {
            file: &file,
            size: ByteSize::from_mib(2),
            access: FileAccess::ReadOnly,
            start: Some(GuestAddress::new(start)),
        }])
    };
    let attached = attach_at(SECOND).unwrap().remove(0);
    assert_eq!(attached.range().start.as_u64(), SECOND);
    let not_aligned = FIRST + (2 << 20);
    for invalid in [0, 4 << 30, not_aligned, SECOND, u64::MAX] {
        assert!(attach_at(invalid).is_err(), "{invalid:#x}");
    }
    attach_at(FIRST).unwrap();
    assert_eq!(memory.attached_files().len(), 2);
}

#[test]
fn a_detached_file_stays_mapped_while_it_is_in_a_buffer_list() {
    let memory = memory();
    let (disk, source) = (file(ByteSize::from_mib(2)), file(ByteSize::from_kib(4)));
    source.write_all_at(b"12345678", 0).unwrap();
    let attach = || {
        let attached = attach(&memory, &[(&disk, FileAccess::ReadWrite)]);
        attached.unwrap().remove(0)
    };
    let mut buffers = IoBuffers::new(memory.clone());
    let push = |buffers: &mut IoBuffers| {
        for address in [FIRST, FIRST + 8] {
            let address = GuestAddress::new(address);
            buffers.push(address, ByteSize::from_bytes(4)).unwrap();
        }
    };
    let attached = attach();
    push(&mut buffers);
    memory.detach_file(&attached);
    // The users are this test and the list.
    assert_eq!(attached.user_count(), 2);
    let outside = buffers.push(GuestAddress::new(FIRST), ByteSize::from_bytes(4));
    assert!(outside.is_err());
    // A transfer that began earlier still reaches the file.
    let size = buffers.read_from_position(&source, 0).unwrap();
    assert_eq!(size, ByteSize::from_bytes(8));
    let mut content = [0; 12];
    disk.read_exact_at(&mut content, 0).unwrap();
    assert_eq!((&content[..4], &content[8..]), (&b"1234"[..], &b"5678"[..]));
    buffers.remove_front(1);
    assert_eq!(attached.user_count(), 2);
    buffers.remove_front(1);
    assert_eq!(attached.user_count(), 1);

    let attached = attach();
    push(&mut buffers);
    memory.detach_file(&attached);
    buffers.clear();
    assert_eq!(attached.user_count(), 1);
}

#[test]
fn a_truncated_attached_file_is_a_loss_and_not_a_crash() {
    let memory = memory();
    let file = file(ByteSize::from_mib(2));
    attach(&memory, &[(&file, FileAccess::ReadWrite)]).unwrap();
    let signal = Arc::new(eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC).unwrap());
    memory.signal_losses_to(Arc::clone(&signal));
    memory.declare_whole();
    assert!(memory.check_content().is_ok());
    file.set_len(0x1000).unwrap();
    assert_eq!(read(&memory, FIRST + 0x1000).unwrap(), [0; 4]);
    let Err(MemoryError::Lost { cause }) = memory.check_content() else {
        unreachable!("the loss is not reported");
    };
    assert!(matches!(*cause, MemoryError::AttachedFileLost));
    assert_eq!(rustix::io::read(&signal, &mut [0; 8]).unwrap(), 8);

    // A file that is attached later reports its loss in the same way.
    memory.detach_file(&memory.attached_files()[0]);
    assert!(memory.check_content().is_ok());
    file.set_len(ByteSize::from_mib(2).as_u64()).unwrap();
    attach(&memory, &[(&file, FileAccess::ReadWrite)]).unwrap();
    file.set_len(0x1000).unwrap();
    assert_eq!(read(&memory, FIRST + 0x1000).unwrap(), [0; 4]);
    assert!(memory.check_content().is_err());
    assert_eq!(rustix::io::read(&signal, &mut [0; 8]).unwrap(), 8);
}

#[test]
fn a_lost_page_of_an_attached_file_is_not_written_to_another_file() {
    let memory = memory();
    let (image, target) = (file(ByteSize::from_mib(2)), file(ByteSize::from_kib(4)));
    let attached = attach(&memory, &[(&image, FileAccess::ReadWrite)]).unwrap();
    let mut buffers = IoBuffers::new(memory.clone());
    let lost = GuestAddress::new(FIRST + 0x1000);
    buffers.push(lost, ByteSize::from_bytes(4)).unwrap();
    buffers.write_to_position(&target, 0).unwrap();
    target.write_all_at(b"file", 0).unwrap();
    image.set_len(0x1000).unwrap();
    // This access replaces the page by zeros, which the kernel could then read.
    assert_eq!(read(&memory, lost.as_u64()).unwrap(), [0; 4]);
    assert!(buffers.write_to_position(&target, 0).is_err());
    memory.detach_file(&attached[0]);
    assert!(buffers.write_to_position(&target, 0).is_err());
    let mut content = [0; 4];
    target.read_exact_at(&mut content, 0).unwrap();
    assert_eq!(content, *b"file");
}

#[test]
fn a_truncated_attached_file_is_found_without_an_access() {
    let memory = memory();
    assert!(!memory.has_files_to_check());
    let file = file(ByteSize::from_mib(2));
    attach(&memory, &[(&file, FileAccess::ReadWrite)]).unwrap();
    // A reboot of the guest does not change the attached files.
    memory.declare_whole();
    assert!(memory.has_files_to_check());
    memory.check_file_sizes().unwrap();
    file.set_len(ByteSize::from_mib(2).as_u64() - 1).unwrap();
    let Err(MemoryError::Lost { cause }) = memory.check_file_sizes() else {
        unreachable!("the loss is not reported");
    };
    assert!(matches!(*cause, MemoryError::AttachedFileLost));
}

#[test]
fn an_unreadable_attached_file_is_a_loss() {
    let memory = memory();
    assert!(memory.declare_unreadable().is_none());
    let disk = file(ByteSize::from_mib(2));
    attach(&memory, &[(&disk, FileAccess::ReadWrite)]).unwrap();
    assert!(memory.check_content().is_ok());
    // The RAM is not from a file, so only the attached file can be the cause.
    let cause = memory.declare_unreadable().unwrap();
    assert!(matches!(*cause, MemoryError::AttachedFileLost));
    assert!(memory.check_content().is_err());
}
