//! Tests with a listening socket.

use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::time::Duration;
use std::{env, process, thread};

use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_memory_protocol::KilnMessage;
use kiln_message_socket::{MessageSocket, connect as dial};
use kiln_paging::{ServedMemory, ServerSocket};
use kiln_units::{ByteSize, GuestAddress};

use super::*;
use crate::gate::LIMIT;

/// Returns a unique path.
fn path(name: &str) -> PathBuf {
    env::temp_dir().join(format!("kiln-memory-server-{name}-{}", process::id()))
}

#[test]
fn kiln_loads_its_memory_from_the_server() {
    const SIZE: u64 = 6 << 20;
    let path = path("kiln");
    let listener = Listener::new(&path).unwrap();
    let stop = Cancellation::new().unwrap();
    let ranges = [RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_bytes(SIZE),
    }];
    let source = Numbered {
        zeros: vec![5, 6, 7, 1535],
        ..Numbered::default()
    };
    let content = memory(SIZE / PAGE_SIZE, source);
    let server = Server::new(|vm: &Vm, _: &Cancellation| {
        assert_eq!(vm.snapshot, "web");
        Ok(content.clone())
    });
    thread::scope(|scope| {
        let serving = scope.spawn(|| server.serve(listener, &stop));
        // Two VMs at the same time.
        let loaded = [(); 2].map(|()| {
            scope.spawn(|| {
                let memory = GuestMemory::new(&ranges, Backing::Private).unwrap();
                let socket = ServerSocket::Path(&path);
                let mut loading = ServedMemory::connect(&memory, "web", socket, LIMIT).unwrap();
                loading.provide_all().unwrap();
                for number in 0..SIZE / PAGE_SIZE {
                    let address = GuestAddress::new(number * PAGE_SIZE + 4088);
                    let value: u64 = memory.read(address).unwrap();
                    let is_zero = [5, 6, 7, 1535].contains(&number);
                    let byte = if is_zero { 0 } else { number % 256 };
                    assert_eq!(value, byte * 0x0101_0101_0101_0101);
                }
            })
        });
        for loaded in loaded {
            loaded.join().unwrap();
        }
        stop.cancel();
        serving.join().unwrap().unwrap();
    });
    assert!(!path.exists());
}

#[test]
fn kiln_continues_with_the_next_server() {
    const SIZE: u64 = 6 << 20;
    const CHUNK_SIZE: u64 = 2 << 20;
    let path = path("restart");
    let ranges = [RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_bytes(SIZE),
    }];
    let (sender, fetched) = channel();
    // The first server has only the first chunk, and waits for the others.
    let memory_of = |available: Range<u64>| {
        let sender = sender.clone();
        let source = Fetching(move |chunk, cancellation: &Cancellation| {
            sender.send(chunk).unwrap();
            if !available.contains(&chunk) {
                let _ = cancellation.wait(LIMIT);
                return Err("cancelled".into());
            }
            let byte = u8::try_from(chunk + 1)?;
            Ok(Chunk::bytes(vec![byte; usize::try_from(CHUNK_SIZE)?]))
        });
        let memory = Memory::new(SIZE, CHUNK_SIZE, Arc::new(source)).unwrap();
        memory.with_identity("web-1").unwrap()
    };
    thread::scope(|scope| {
        let serve = |memory: Memory| {
            let (listener, stop) = (Listener::new(&path).unwrap(), Cancellation::new().unwrap());
            let end = stop.clone();
            let server = Server::new(move |_: &Vm, _: &Cancellation| Ok(memory.clone()));
            (scope.spawn(move || server.serve(listener, &end)), stop)
        };
        let (first, stop_first) = serve(memory_of(0..1));
        let guest = GuestMemory::new(&ranges, Backing::Private).unwrap();
        let socket = ServerSocket::Path(&path);
        let mut loading = ServedMemory::connect(&guest, "web", socket, LIMIT).unwrap();
        let loaded = scope.spawn(move || loading.provide_all());
        let mut chunks: Vec<_> = (0..3)
            .map(|_| fetched.recv_timeout(LIMIT).unwrap())
            .collect();
        chunks.sort_unstable();
        assert_eq!(chunks, [0, 1, 2]);
        while guest.read::<u64>(GuestAddress::new(0)).unwrap() == 0 {
            thread::yield_now();
        }
        stop_first.cancel();
        first.join().unwrap().unwrap();
        let (second, stop_second) = serve(memory_of(0..3));
        loaded.join().unwrap().unwrap();
        // The guest has kept the first chunk.
        let mut chunks: Vec<_> = fetched.try_iter().collect();
        chunks.sort_unstable();
        assert_eq!(chunks, [1, 2]);
        for chunk in 0..3 {
            let last = GuestAddress::new((chunk + 1) * CHUNK_SIZE - 8);
            let value: u64 = guest.read(last).unwrap();
            assert_eq!(value, (chunk + 1) * 0x0101_0101_0101_0101);
        }
        stop_second.cancel();
        second.join().unwrap().unwrap();
    });
}

/// Announces more ranges than fit in the buffer of the socket.
struct Alternating;

impl MemorySource for Alternating {
    fn fetch(&self, _: u64, _: &Cancellation) -> Result<Chunk, SourceError> {
        Ok(Chunk::zeros())
    }

    fn is_zero(&self, chunk: u64) -> bool {
        chunk.is_multiple_of(2)
    }
}

#[test]
fn a_vm_that_receives_nothing_does_not_delay_the_end_of_the_server() {
    const PAGES: u64 = 100_000;
    let path = path("silent");
    let listener = Listener::new(&path).unwrap();
    let stop = Cancellation::new().unwrap();
    let server = Server::new(|_: &Vm, _: &Cancellation| Ok(memory(PAGES, Alternating)));
    let (sender, finished) = channel();
    thread::scope(|scope| {
        scope.spawn(|| sender.send(server.serve(listener, &stop)).unwrap());
        let socket = dial(&path, LIMIT).unwrap();
        let mut vm = MessageSocket::<KilnMessage, ServerMessage>::new(socket);
        vm.queue(KilnMessage::Hello {
            versions: vec![1],
            snapshot: String::new(),
            memory_bytes: PAGES * PAGE_SIZE,
            page_bytes: PAGE_SIZE,
            piece_bytes: 2 << 20,
            window: 64,
        });
        vm.flush().unwrap();
        thread::sleep(Duration::from_millis(50));
        assert!(finished.try_recv().is_err());
        stop.cancel();
        finished.recv_timeout(LIMIT).unwrap().unwrap();
        // The messages before the end can still be received.
        assert!(vm.receive().unwrap().is_some());
    });
}
