//! Tests of the order and the content of the answers.

use std::fs::File;
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::atomic::{AtomicU32, Ordering};

use kiln_memory_protocol::WINDOW;

use super::*;
use crate::gate::LIMIT;
use crate::memory::chunk::file_in_memory;

#[test]
fn wanted_chunks_are_provided_once() {
    let vm = connect(memory(8, Numbered::default()));
    greet(&vm, 8, 64);
    let Part { position, size } = pages(2..5);
    vm.want(position, size);
    let mut positions = Vec::new();
    for _ in 0..3 {
        let (id, part, content) = hear_offer(&vm);
        assert_eq!(content, page(part.position / PAGE_SIZE));
        positions.push(part.position / PAGE_SIZE);
        take(&vm, id);
    }
    positions.sort_unstable();
    assert_eq!(positions, [2, 3, 4]);
    vm.want(3 * PAGE_SIZE, PAGE_SIZE);
    vm.hear_nothing();
    vm.say(r#"{"complete":{}}"#);
    vm.end().unwrap();
    assert!(vm.hear_or_end().is_none());
}

#[test]
fn the_last_chunk_can_be_short() {
    let source = Fetching(|_, _: &_| Ok(Chunk::bytes(vec![7; 4 << 12])));
    let memory = Memory::new(5 * PAGE_SIZE, 4 * PAGE_SIZE, Arc::new(source)).unwrap();
    let vm = connect(memory);
    greet(&vm, 5, 64);
    vm.want(4 * PAGE_SIZE, PAGE_SIZE);
    let (_, part, content) = hear_offer(&vm);
    assert_eq!((part, content), (pages(4..5), vec![7; 4096]));
}

#[test]
fn zeros_need_neither_a_file_nor_the_window() {
    struct Zeros;
    impl MemorySource for Zeros {
        fn fetch(&self, _: u64, _: &Cancellation) -> Result<Chunk, SourceError> {
            Ok(Chunk::zeros())
        }
        fn is_zero(&self, chunk: u64) -> bool {
            chunk != 2 && chunk != 4
        }
    }
    let vm = connect(memory(6, Zeros));
    greet(&vm, 6, 1);
    for expected in [pages(0..2), pages(3..4), pages(5..6)] {
        assert_eq!(vm.hear(), ServerMessage::Zeros(expected));
    }
    vm.want(0, 6 * PAGE_SIZE);
    for expected in [pages(2..3), pages(4..5)] {
        assert_eq!(vm.hear(), ServerMessage::Zeros(expected));
    }
    vm.hear_nothing();
}

#[test]
fn wanted_chunks_precede_those_to_prefetch() {
    let (source, starts) = gated();
    let ahead = vec![9, 8, 7, 6];
    let memory = Memory::new(20 * PAGE_SIZE, PAGE_SIZE, Arc::<Numbered>::clone(&source));
    let vm = connect(memory.unwrap().with_ahead(ahead).unwrap());
    greet(&vm, 20, 64);
    let next = || starts.recv_timeout(LIMIT).unwrap();
    // Only one of the two fetches prefetches.
    assert_eq!(next(), 9);
    vm.say(r#"{"soon":{"ranges":[{"position":4096,"size":8192},{"position":32768,"size":4096}]}}"#);
    vm.want(15 * PAGE_SIZE, PAGE_SIZE);
    assert_eq!(next(), 15);
    vm.want(7 * PAGE_SIZE, PAGE_SIZE);
    while lock(&source.waited).len() < 2 {
        std::thread::yield_now();
    }
    let gate = source.gate.as_ref().unwrap();
    // The first of each pair makes room for the second.
    for (finished, started) in [(9, 7), (15, 1), (1, 2), (2, 8), (8, 6)] {
        gate.release(finished);
        assert_eq!(next(), started);
    }
    vm.disconnect();
    vm.end().unwrap();
    assert_eq!(*lock(&source.waited), [15, 7]);
}

#[test]
fn chunks_that_the_guest_has_are_not_fetched() {
    let source = Fetching(|chunk, _: &_| Ok(Chunk::bytes(page(chunk).repeat(2))));
    // The last chunk has one page.
    let memory = Memory::new(9 * PAGE_SIZE, 2 * PAGE_SIZE, Arc::new(source)).unwrap();
    let vm = connect(memory);
    greet(&vm, 9, 64);
    // Chunks 0 and 4 are complete, and the guest has half of the chunks 1 and 3.
    vm.say(
        r#"{"present":{"ranges":[{"position":0,"size":12288},{"position":28672,"size":8192}]}}"#,
    );
    vm.want(0, 9 * PAGE_SIZE);
    let mut offered: Vec<_> = (0..3).map(|_| hear_offer(&vm).1.position).collect();
    offered.sort_unstable();
    assert_eq!(offered, [2, 4, 6].map(|page| page * PAGE_SIZE));
    vm.hear_nothing();
}

#[test]
fn chunks_that_the_guest_waited_for_are_reported_once() {
    let source = Arc::new(Numbered::default());
    let memory = Memory::new(
        16 * PAGE_SIZE,
        2 * PAGE_SIZE,
        Arc::<Numbered>::clone(&source),
    );
    let vm = connect(memory.unwrap());
    greet(&vm, 16, 64);
    vm.want(6 * PAGE_SIZE, PAGE_SIZE);
    vm.want(7 * PAGE_SIZE, PAGE_SIZE);
    vm.want(0, 3 * PAGE_SIZE);
    vm.say(r#"{"complete":{}}"#);
    vm.end().unwrap();
    assert_eq!(*lock(&source.waited), [3, 0, 1]);
}

#[test]
fn at_most_the_window_is_offered() {
    let vm = connect(memory(100, Numbered::default()));
    greet(&vm, 100, 3);
    vm.want(0, 100 * PAGE_SIZE);
    let ids: Vec<_> = (0..3).map(|_| hear_offer(&vm).0).collect();
    vm.hear_nothing();
    take(&vm, ids[1]);
    hear_offer(&vm);
    vm.hear_nothing();

    let vm = connect(memory(100, Numbered::default()));
    greet(&vm, 100, usize::MAX);
    vm.want(0, 100 * PAGE_SIZE);
    for _ in 0..WINDOW {
        hear_offer(&vm);
    }
    vm.hear_nothing();
}

#[test]
fn a_vm_cannot_change_the_file_of_a_chunk() {
    let content = Arc::new(file_in_memory(&page(5)).unwrap());
    let fetch = move |_, _: &_| Ok(Chunk::file(Arc::clone(&content), 0));
    let vm = connect(memory(1, Fetching(fetch)));
    greet(&vm, 1, 64);
    vm.want(0, PAGE_SIZE);
    let file = vm.hear_with_file().1.unwrap();
    assert!(file.write_at(&[1], 0).is_err());
    // Another user cannot open the file for writing through `/proc`.
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o755);
    let mut content = vec![0; 4096];
    file.read_exact_at(&mut content, 0).unwrap();
    assert_eq!(content, page(5));
}

#[test]
fn a_file_is_released_after_it_is_taken() {
    /// A file that counts its releases.
    struct Entry(Arc<File>, Arc<AtomicU32>);
    impl AsFd for Entry {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.0.as_fd()
        }
    }
    impl Drop for Entry {
        fn drop(&mut self) {
            self.1.fetch_add(1, Ordering::Relaxed);
        }
    }
    let content = [vec![0; 100], page(5)].concat();
    let file = Arc::new(file_in_memory(&content).unwrap());
    let released = Arc::new(AtomicU32::new(0));
    let count = Arc::clone(&released);
    let entry = move |_, _: &_| {
        let entry = Entry(Arc::clone(&file), Arc::clone(&count));
        Ok(Chunk::file(entry, 100))
    };
    let vm = connect(memory(3, Fetching(entry)));
    greet(&vm, 3, 64);
    vm.want(0, 2 * PAGE_SIZE);
    let (id, _, content) = hear_offer(&vm);
    assert_eq!(content, page(5));
    hear_offer(&vm);
    vm.hear_nothing();
    assert_eq!(released.load(Ordering::Relaxed), 0);
    take(&vm, id);
    vm.disconnect();
    vm.end().unwrap();
    assert_eq!(released.load(Ordering::Relaxed), 2);
}
