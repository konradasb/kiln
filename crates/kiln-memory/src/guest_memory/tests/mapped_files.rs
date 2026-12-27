//! Tests of memory that is mapped from a file.

use rustix::event::{EventfdFlags, eventfd};
use rustix::fs::{MemfdFlags, memfd_create};

use super::*;

/// Returns a file with the memory of a guest, in which each page starts with this number.
fn file() -> File {
    let saved = memory();
    for page in [0, 0x1000, 0x4000] {
        saved.write(GuestAddress::new(page), &(page + 7)).unwrap();
    }
    let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    let _ = saved.write_to_file(&file, |_| true).unwrap();
    file
}

/// Returns memory that is entirely mapped from a file.
fn mapped(file: &File) -> GuestMemory {
    let memory = GuestMemory::new(&LAYOUT, Backing::Private).unwrap();
    memory
        .map_whole_file(file, 0..memory.whole_file_size())
        .unwrap();
    memory
}

fn read(memory: &GuestMemory, address: u64) -> u64 {
    memory.read(GuestAddress::new(address)).unwrap()
}

#[test]
fn guests_share_the_file_and_have_private_changes() {
    let file = file();
    let (one, other) = (mapped(&file), mapped(&file));
    assert_eq!(
        [0, 0x1000, 0x4000].map(|page| read(&one, page)),
        [7, 0x1007, 0x4007]
    );
    one.write(GuestAddress::new(0x1000), &1_u64).unwrap();
    assert_eq!(read(&one, 0x1000), 1);
    assert_eq!(read(&other, 0x1000), 0x1007);
    assert_eq!(read(&mapped(&file), 0x1000), 0x1007);
    assert!(one.check_content().is_ok());
}

#[test]
fn a_forgotten_page_has_the_content_of_the_file() {
    let memory = mapped(&file());
    let page = GuestAddress::new(0x1000);
    memory.write(page, &1_u64).unwrap();
    let range = RamRange {
        start: page,
        size: ByteSize::from_kib(4),
    };
    memory.forget(range).unwrap();
    assert_eq!(read(&memory, 0x1000), 0x1007);
}

#[test]
fn cleared_memory_is_detached_from_the_file() {
    let file = file();
    let memory = mapped(&file);
    memory.clear().unwrap();
    memory.declare_whole();
    file.set_len(0).unwrap();
    assert_eq!([0, 0x1000, 0x4000].map(|page| read(&memory, page)), [0; 3]);
    assert!(memory.check_content().is_ok());
    assert!(memory.declare_unreadable().is_none());
}

#[test]
fn a_truncated_file_is_a_loss_and_not_a_crash() {
    let file = file();
    let (memory, other) = (mapped(&file), mapped(&self::file()));
    let signal = Arc::new(eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC).unwrap());
    memory.signal_losses_to(Arc::clone(&signal));
    file.set_len(0x2000).unwrap();
    assert_eq!(read(&memory, 0), 7);
    assert!(memory.check_content().is_ok());
    assert!(rustix::io::read(&signal, &mut [0; 8]).is_err());
    assert_eq!(read(&memory, 0x4000), 0);
    assert!(matches!(
        memory.check_content(),
        Err(MemoryError::Lost { .. })
    ));
    assert_eq!(rustix::io::read(&signal, &mut [0; 8]).unwrap(), 8);
    // The loss does not affect another guest.
    assert!(other.check_content().is_ok());
    assert_eq!(read(&other, 0x4000), 0x4007);
}

#[test]
fn memory_without_files_reports_no_loss() {
    let memory = GuestMemory::new(&LAYOUT, Backing::Private).unwrap();
    assert!(memory.declare_unreadable().is_none());
    let memory = mapped(&file());
    assert!(memory.declare_unreadable().is_some());
    assert!(memory.check_content().is_err());
    memory.declare_whole();
    assert!(memory.check_content().is_ok());
}

#[test]
fn shared_memory_is_not_replaced() {
    let memory = memory();
    let result = memory.map_whole_file(&file(), 0..0x1000);
    assert!(matches!(result, Err(MemoryError::Host { .. })));
}
