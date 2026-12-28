//! Tests of files that the guest accesses as memory.

use std::os::unix::fs::FileExt;

use rustix::event::{EventfdFlags, eventfd};
use rustix::fs::{MemfdFlags, memfd_create};

use super::*;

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

fn attach(memory: &GuestMemory, files: &[(&File, FileAccess)]) -> Result<(), MemoryError> {
    let files = files.iter().map(|(file, access)| FileToAttach {
        file,
        size: ByteSize::from_bytes(file.metadata().unwrap().len()),
        access: *access,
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
    let found: Vec<_> = memory.attached_files().collect();
    let expected = [
        (FIRST, ByteSize::from_mib(4), FileAccess::ReadWrite),
        (SECOND, ByteSize::from_mib(2), FileAccess::ReadOnly),
    ];
    for ((range, access), expected) in found.iter().zip(expected) {
        assert_eq!((range.start.as_u64(), range.size, *access), expected);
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
    let size = ByteSize::from_kib(4);
    assert!(memory.writable_host_range(start, size).is_err());
    assert!(memory.host_range(start, size).is_ok());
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
    assert_eq!(memory.regions_with_files().count(), LAYOUT.len() + 1);
    // Virtqueues cannot be in a file.
    let start = GuestAddress::new(FIRST);
    assert!(memory.load_acquire(start).is_err());
    assert!(memory.store_release(start, 1).is_err());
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
    let memory = memory();
    attach(&memory, &[(&file, FileAccess::ReadOnly)]).unwrap();
    let refused = attach(&memory, &[(&file, FileAccess::ReadOnly)]);
    assert!(matches!(refused, Err(MemoryError::Host { .. })));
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
