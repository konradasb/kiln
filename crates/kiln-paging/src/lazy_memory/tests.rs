//! Tests of lazy memory. Tests that withhold memory require Linux 6.8 and the privilege to do so.

use std::fs::File;
use std::ops::ControlFlow;
use std::thread;
use std::time::Duration;

use kiln_memory::MemoryState;
use kiln_snapshot::PageSet;
use rustix::event::{EventfdFlags, eventfd};
use rustix::fs::{MemfdFlags, memfd_create};

use super::*;
use crate::saved_guest::{PAGES, file, memory, read};

#[test]
#[ignore = "needs a lab host"]
fn an_access_loads_its_piece() {
    let memory = memory();
    let mut lazy = LazyMemory::new(&memory, Arc::new(MemoryChain::new([], file()))).unwrap();
    // Two of the seven pieces have no data, and the last pieces are small.
    let pieces = 2048 + 2048 + 1032 + 2048 + 1028;
    let missing = ByteSize::from_kib(pieces);
    assert_eq!(lazy.missing_size(), missing);
    assert_eq!(memory.state(), MemoryState::Restoring { missing });
    assert_eq!(read(&memory, 2 << 20), 0);
    let stop = Arc::new(eventfd(0, EventfdFlags::CLOEXEC).unwrap());
    let pager = {
        let stop = Arc::clone(&stop);
        thread::spawn(move || (lazy.provide_until(&stop).unwrap(), lazy))
    };
    // Several threads access the same piece at once.
    thread::scope(|scope| {
        for (address, value) in PAGES.into_iter().take(5).cycle().take(20) {
            let memory = &memory;
            scope.spawn(move || assert_eq!(read(memory, address), value));
        }
    });
    assert_eq!(read(&memory, 0x2000), 0);
    rustix::io::write(&*stop, &1_u64.to_ne_bytes()).unwrap();
    let (progress, mut lazy) = pager.join().unwrap();
    assert_eq!(progress, Progress::Stopped);
    let missing = ByteSize::from_kib(1028);
    assert_eq!(lazy.missing_size(), missing);
    assert_eq!(memory.state(), MemoryState::Restoring { missing });

    let (address, value) = PAGES[5];
    let waiting = {
        let memory = memory.clone();
        thread::spawn(move || read(&memory, address))
    };
    let never = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
    assert!(memory.check_content().is_ok());
    assert_eq!(lazy.provide_until(&never).unwrap(), Progress::Complete);
    assert_eq!(waiting.join().unwrap(), value);
    assert_eq!(memory.state(), MemoryState::Resident);
    // A new snapshot of the restored guest has the same content.
    let again = memory.write_to_file(&file(), |_| true).unwrap();
    assert_eq!(again, ControlFlow::Continue(()));
    for (address, value) in PAGES {
        assert_eq!(read(&memory, address), value);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_discarded_page_is_loaded_again() {
    let memory = memory();
    let mut lazy = LazyMemory::new(&memory, Arc::new(MemoryChain::new([], file()))).unwrap();
    let stop = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
    thread::scope(|scope| {
        let pager = scope.spawn(|| lazy.provide_until(&stop).unwrap());
        let (address, value) = PAGES[0];
        let page = RamRange {
            start: GuestAddress::new(address),
            size: ByteSize::from_kib(4),
        };
        // A page that was never present is not affected.
        memory.forget(page).unwrap();
        for expected in [value, 0, 0] {
            thread::scope(|readers| {
                for _ in 0..4 {
                    readers.spawn(|| assert_eq!(read(&memory, address), expected));
                }
            });
            memory.write(page.start, &7_u64).unwrap();
            memory.forget(page).unwrap();
        }
        rustix::io::write(&stop, &1_u64.to_ne_bytes()).unwrap();
        assert_eq!(pager.join().unwrap(), Progress::Stopped);
    });
}

#[test]
#[ignore = "needs a lab host"]
fn an_unreadable_piece_blocks_its_readers() {
    let memory = memory();
    let file = file();
    let files = MemoryChain::new([], file.try_clone().unwrap());
    let mut lazy = LazyMemory::new(&memory, Arc::new(files)).unwrap();
    file.set_len(4 << 20).unwrap();
    let waiting = {
        let memory = memory.clone();
        thread::spawn(move || read(&memory, PAGES[2].0))
    };
    let never = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
    let error = lazy.provide_until(&never).unwrap_err();
    assert!(matches!(*error, MemoryError::File { .. }), "{error}");
    assert!(memory.check_content().is_err());
    thread::sleep(Duration::from_millis(20));
    assert!(!waiting.is_finished());
    // The caller can read the zeros only after an explicit drop.
    drop(lazy);
    assert_eq!(waiting.join().unwrap(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_page_is_read_from_the_newest_file() {
    let memory = memory();
    let page_count = memory.whole_file_size() / 4096;
    let mut changed = PageSet::new(page_count);
    let newer = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    newer.set_len(memory.whole_file_size()).unwrap();
    // One page became zero, which is a hole. Another is in a piece without data in the parent.
    changed.insert(3);
    for (page, value) in [(4_u64, 7_u64), (1024 + 512, 8)] {
        changed.insert(page);
        rustix::io::pwrite(&newer, &value.to_ne_bytes(), page * 4096).unwrap();
    }
    let files = MemoryChain::new([(newer, changed)], file());
    let mut lazy = LazyMemory::new(&memory, Arc::new(files)).unwrap();
    let pieces = 2048 + 2048 + 2048 + 1032 + 2048 + 1028;
    assert_eq!(lazy.missing_size(), ByteSize::from_kib(pieces));
    let stop = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
    let expected = PAGES
        .into_iter()
        .filter(|(address, _)| *address != 0x3000)
        .chain([
            (0x3000, 0),
            (0x4000, 7),
            (6 << 20, 8),
            ((6 << 20) + 0x1000, 0),
        ]);
    thread::scope(|scope| {
        let reader = scope.spawn(|| {
            for (address, value) in expected {
                assert_eq!(read(&memory, address), value, "{address:#x}");
            }
        });
        assert_eq!(lazy.provide_until(&stop).unwrap(), Progress::Complete);
        reader.join().unwrap();
    });
}
