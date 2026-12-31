//! Tests with a simulated server. Tests that withhold memory require Linux 6.8 and the privilege to
//! do so.

use std::ops::ControlFlow;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::channel;
use std::thread;

use kiln_memory::{Backing, MemoryState, PluggableRange, RamRange};
use kiln_memory_protocol::{Client, PIECE_SIZE};
use kiln_units::{ByteSize, GuestAddress};
use rustix::event::{EventfdFlags, eventfd};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socket, socketpair};

use super::*;

mod restarts;

/// Two ranges of 4 and 2 MiB with a gap between them.
const LAYOUT: [RamRange; 2] = [
    RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_mib(4),
    },
    RamRange {
        start: GuestAddress::new(1 << 32),
        size: ByteSize::from_mib(2),
    },
];

/// The total size of both ranges.
const SIZE: u64 = 6 << 20;

/// The time limit of the server.
const TIMEOUT: Duration = Duration::from_secs(20);

fn memory() -> GuestMemory {
    GuestMemory::new(&LAYOUT, Backing::Private).unwrap()
}

/// Returns the number at the start of a page in the served memory.
fn content(position: u64) -> u64 {
    position / PAGE_SIZE + 1
}

/// Returns the memory file of a snapshot, in which each page contains its number.
fn file() -> File {
    let saved = memory();
    for position in (0..SIZE).step_by(4096) {
        let address = address(position);
        saved.write(address, &content(position)).unwrap();
    }
    let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    let outcome = saved.write_to_file(&file, |_| true).unwrap();
    assert_eq!(outcome, ControlFlow::Continue(()));
    file
}

fn address(position: u64) -> GuestAddress {
    let low = LAYOUT[0].size.as_u64();
    GuestAddress::new(if position < low {
        position
    } else {
        position - low + (1 << 32)
    })
}

fn read(memory: &GuestMemory, position: u64) -> u64 {
    memory.read(address(position)).unwrap()
}

/// Returns memory from a server that runs this function in another thread.
fn served<T: Send + 'static>(
    memory: &GuestMemory,
    serve: impl FnOnce(Client) -> T + Send + 'static,
) -> (Result<ServedMemory, MemoryError>, thread::JoinHandle<T>) {
    served_within(TIMEOUT, memory, serve)
}

/// Does the same with another time limit.
fn served_within<T: Send + 'static>(
    timeout: Duration,
    memory: &GuestMemory,
    serve: impl FnOnce(Client) -> T + Send + 'static,
) -> (Result<ServedMemory, MemoryError>, thread::JoinHandle<T>) {
    let flags = SocketFlags::CLOEXEC;
    let pair = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None);
    let (kiln, server) = pair.unwrap();
    let server = thread::spawn(move || serve(Client::from(server)));
    let socket = ServerSocket::Connection(kiln);
    (
        ServedMemory::connect(memory, "web", socket, timeout),
        server,
    )
}

fn provide(id: u64, positions: Range<u64>) -> ServerMessage {
    ServerMessage::Provide {
        id,
        position: positions.start,
        size: positions.end - positions.start,
        offset: positions.start,
    }
}

/// Returns the answer to `hello` in the first version of the protocol.
fn first_welcome() -> ServerMessage {
    ServerMessage::Welcome {
        version: 1,
        memory: None,
    }
}

/// Returns all messages of Kiln until it closes the connection.
fn listen(client: &mut Client) -> Vec<KilnMessage> {
    std::iter::from_fn(|| client.receive().unwrap()).collect()
}

#[test]
fn all_memory_can_be_loaded_before_the_guest_runs() {
    let memory = memory();
    let (served, other_end) = served(&memory, |mut client| client.serve(&file()).unwrap());
    served.unwrap().provide_all().unwrap();
    for position in (0..SIZE).step_by(4096) {
        assert_eq!(read(&memory, position), content(position));
    }
    let all = KilnMessage::Want(Part::from(0..SIZE));
    let said = [all, KilnMessage::Taken { id: 1 }, KilnMessage::Complete {}];
    assert_eq!(other_end.join().unwrap(), said);
}

#[test]
fn unplugged_blocks_are_not_missing() {
    let block = |number| RamRange {
        start: GuestAddress::new((4 << 30) + number * PIECE_SIZE),
        size: ByteSize::from_bytes(PIECE_SIZE),
    };
    let pluggable = PluggableRange {
        range: RamRange {
            size: ByteSize::from_mib(16),
            ..block(0)
        },
        block_size: block(0).size,
    };
    let memory = GuestMemory::with_pluggable(&LAYOUT[..1], Some(pluggable), Backing::Private);
    let memory = memory.unwrap();
    for number in [0, 2, 3] {
        memory.plug(block(number)).unwrap();
    }
    let (served, other_end) = served(&memory, |mut client| {
        let file = file();
        file.set_len(20 << 20).unwrap();
        client.serve(&file).unwrap()
    });
    served.unwrap().provide_all().unwrap();
    let position = LAYOUT[0].size.as_u64();
    let first = memory.read::<u64>(block(0).start).unwrap();
    assert_eq!(first, content(position));
    let said = other_end.join().unwrap();
    let wants = said.iter().filter_map(|said| match said {
        KilnMessage::Want(part) => Some((part.position / PIECE_SIZE, part.size / PIECE_SIZE)),
        _ => None,
    });
    assert_eq!(wants.collect::<Vec<_>>(), [(0, 3), (4, 2)]);
    assert_eq!(said.last(), Some(&KilnMessage::Complete {}));
}

#[test]
fn a_server_can_provide_ranges_in_any_order() {
    let memory = memory();
    let (served, other_end) = served(&memory, |mut client| {
        let hello = client.greet().unwrap();
        assert!(matches!(
            hello,
            KilnMessage::Hello {
                memory_bytes: SIZE,
                ..
            }
        ));
        let file = file();
        let zeros = ServerMessage::Zeros(Part::from(0x3000..0x5000));
        client.send(&zeros, None).unwrap();
        // The ranges include the gap, overlap present memory and are small. The last ones are sent
        // first.
        for (id, positions) in [
            (9, 0x20_0000..0x50_0000),
            (0, 0x2000..0x6000),
            (3, 0x50_0000..SIZE),
            (u64::MAX, 0x6000..0x20_0000),
            (4, 0..0x2000),
        ] {
            client.send(&provide(id, positions), Some(&file)).unwrap();
        }
        listen(&mut client)
    });
    served.unwrap().provide_all().unwrap();
    for position in (0..SIZE).step_by(4096) {
        let is_zero = (0x3000..0x5000).contains(&position);
        let expected = if is_zero { 0 } else { content(position) };
        assert_eq!(read(&memory, position), expected, "{position:#x}");
    }
    let mut said = other_end.join().unwrap();
    assert_eq!(said.pop(), Some(KilnMessage::Complete {}));
    let taken = said
        .iter()
        .filter(|said| matches!(said, KilnMessage::Taken { .. }));
    assert_eq!(taken.count(), 5);
}

#[test]
fn a_range_is_not_requested_if_it_is_already_offered() {
    let (served, other_end) = served(&memory(), |mut client| {
        client.greet().unwrap();
        let offer = provide(1, 0x1000..0x4000);
        client.send(&offer, Some(&file())).unwrap();
        listen(&mut client)
    });
    let mut served = served.unwrap();
    while !served.schedule.has_offers() {
        served.receive().unwrap();
    }
    // The first and the last page of the offer, and the pages around it.
    for (page, is_requested) in [(1, false), (3, false), (0, true), (4, true)] {
        let positions = page * PAGE_SIZE..(page + 1) * PAGE_SIZE;
        let want = KilnMessage::Want(Part::from(positions.clone()));
        served.want(positions);
        let has_want = served.link.unsent().any(|message| *message == want);
        assert_eq!(has_want, is_requested, "{page}");
    }
    drop(served);
    other_end.join().unwrap();
}

/// Returns the error of a restore from a server that completes the handshake and then performs
/// these actions, all before Kiln reads a message.
fn error_after(act: impl FnOnce(&mut Client) + Send + 'static) -> (String, Vec<KilnMessage>) {
    error_within(TIMEOUT, act)
}

/// Does the same with another time limit.
fn error_within(
    timeout: Duration,
    act: impl FnOnce(&mut Client) + Send + 'static,
) -> (String, Vec<KilnMessage>) {
    let (sender, has_acted) = channel();
    let (served, other_end) = served_within(timeout, &memory(), move |mut client| {
        client.greet().unwrap();
        act(&mut client);
        sender.send(()).unwrap();
        listen(&mut client)
    });
    let mut served = served.unwrap();
    has_acted.recv().unwrap();
    let error = served.provide_all().unwrap_err();
    assert!(matches!(error, MemoryError::NotSupplied { .. }), "{error}");
    drop(served);
    (error.to_string(), other_end.join().unwrap())
}

#[test]
fn protocol_violations_are_reported_to_the_server() {
    let part = |position, size| ServerMessage::Zeros(Part { position, size });
    let send = |message: ServerMessage, has_file: bool| {
        error_after(move |client| {
            let file = has_file.then(file);
            client.send(&message, file.as_ref()).unwrap();
        })
    };
    let twice = |count: u64, id: fn(u64) -> u64| {
        error_after(move |client| {
            let file = file();
            for number in 0..count {
                let provide = provide(id(number), 0..SIZE);
                client.send(&provide, Some(&file)).unwrap();
            }
        })
    };
    for ((error, said), expected) in [
        (send(provide(1, 0..4096), false), "`provide` without a file"),
        (send(part(0, 4096), true), "`zeros` with a file"),
        (send(part(0, 4095), false), "not aligned to pages"),
        (send(part(SIZE, 4096), false), "not aligned to pages"),
        (
            send(part(u64::MAX - 4095, 4096), false),
            "not aligned to pages",
        ),
        (send(first_welcome(), false), "second `welcome`"),
        (twice(2, |_| 7), "duplicate `id`"),
        (twice(65, |number| number), "window"),
        (
            error_after(|client| client.send_packet(b"{\"zeros\":", None).unwrap()),
            "invalid message",
        ),
        (
            error_after(|client| {
                let long = vec![b' '; kiln_message_socket::MAX_MESSAGE_SIZE + 1];
                client.send_packet(&long, None).unwrap();
            }),
            "maximum size",
        ),
    ] {
        assert!(error.contains(expected), "{error}");
        let Some(KilnMessage::Failed(Failure { message })) = said.last() else {
            panic!("{said:?}");
        };
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn a_file_without_the_data_is_an_error() {
    let (error, _) = error_after(|client| {
        let file = file();
        file.set_len(SIZE - 1).unwrap();
        client.send(&provide(1, 0..SIZE), Some(&file)).unwrap();
    });
    assert!(error.contains("offered"), "{error}");
    let (error, _) = error_after(|client| {
        let far = ServerMessage::Provide {
            id: 1,
            position: 0,
            size: SIZE,
            offset: u64::MAX - 1,
        };
        client.send(&far, Some(&file())).unwrap();
    });
    assert!(error.contains("offered"), "{error}");
}

#[test]
fn a_stalled_server_is_an_error() {
    let (served, other_end) = served(&memory(), |mut client| {
        client.greet().unwrap();
        let message = "no \u{1b}[31mchunk\n".to_owned();
        let failed = ServerMessage::Failed(Failure { message });
        client.send(&failed, None).unwrap();
    });
    let mut served = served.unwrap();
    // The server closes the connection without reading the request.
    other_end.join().unwrap();
    let error = served.provide_all().unwrap_err().to_string();
    assert!(error.ends_with("failed: no  [31mchunk "), "{error}");

    let (error, said) = error_within(Duration::from_secs(1), |_| {});
    assert!(error.contains("did not respond within 1s"), "{error}");
    assert_eq!(said.len(), 2, "{said:?}");
}

#[test]
fn a_server_must_accept_the_version() {
    let agree = |answer: Option<ServerMessage>| {
        let (served, _) = served(&memory(), move |mut client| {
            client.receive().unwrap();
            if let Some(answer) = answer {
                client.send(&answer, None).unwrap();
                listen(&mut client);
            }
        });
        served.unwrap_err().to_string()
    };
    // Kiln offers only the first version over a passed connection.
    let wrong = agree(Some(ServerMessage::Welcome {
        version: 2,
        memory: None,
    }));
    assert!(wrong.contains("version"), "{wrong}");
    let short = Duration::from_millis(100);
    let (served, _) = served_within(short, &memory(), |mut client| listen(&mut client));
    let silent = served.unwrap_err().to_string();
    assert!(silent.contains("did not respond within 100ms"), "{silent}");
    assert!(agree(None).contains("closed"));
    let path = Path::new("/nonexistent/memory.sock");
    let connect = |socket| ServedMemory::connect(&memory(), "web", socket, TIMEOUT).unwrap_err();
    let error = connect(ServerSocket::Path(path));
    assert!(error.to_string().contains("/nonexistent/memory.sock"));
    let (stream, _peer) = UnixStream::pair().unwrap();
    let unconnected = socket(AddressFamily::UNIX, SocketType::SEQPACKET, None).unwrap();
    let null = File::open("/dev/null").unwrap();
    for other in [stream.into(), unconnected, null.into()] {
        let error = connect(ServerSocket::Connection(other)).to_string();
        assert!(error.contains("not a connected Unix socket"), "{error}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn an_access_loads_its_piece() {
    let memory = memory();
    let (served, other_end) = served(&memory, |mut client| client.serve(&file()).unwrap());
    let mut served = served.unwrap();
    served.withhold().unwrap();
    let missing = ByteSize::from_bytes(SIZE);
    assert_eq!(memory.state(), MemoryState::Restoring { missing });
    let stop = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
    thread::scope(|scope| {
        let pager = scope.spawn(|| served.provide_until(&stop));
        // Several threads access the same page, or other pages of the same piece.
        let readers: Vec<_> = (0..16)
            .map(|number| {
                let position = (number % 8) * (512 << 10) + 0x1000;
                let memory = &memory;
                scope.spawn(move || assert_eq!(read(memory, position), content(position)))
            })
            .collect();
        for reader in readers {
            reader.join().unwrap();
        }
        assert!(!pager.is_finished());
        // The last piece is still missing.
        assert_eq!(read(&memory, SIZE - 4096), content(SIZE - 4096));
        assert_eq!(pager.join().unwrap().unwrap(), Progress::Complete);
    });
    memory.check_content().unwrap();
    assert_eq!(memory.state(), MemoryState::Resident);
    drop(served);
    let said = other_end.join().unwrap();
    assert_eq!(said.last(), Some(&KilnMessage::Complete {}));
    for position in (0..SIZE).step_by(4096) {
        assert_eq!(read(&memory, position), content(position));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn ranges_with_waiting_threads_have_priority() {
    let memory = memory();
    let (served, other_end) = served(&memory, |mut client| {
        client.greet().unwrap();
        let file = file();
        for (id, start) in [(1, 0), (2, 2 << 20)] {
            let positions = start..start + (2 << 20);
            client.send(&provide(id, positions), Some(&file)).unwrap();
        }
        // The last piece has 8 pages of data, followed by zeros.
        let last = 4 << 20;
        let pages = provide(3, last..last + 0x8000);
        client.send(&pages, Some(&file)).unwrap();
        let zeros = ServerMessage::Zeros(Part::from(last + 0x8000..SIZE));
        client.send(&zeros, None).unwrap();
        listen(&mut client)
    });
    let mut served = served.unwrap();
    served.withhold().unwrap();
    let position = (4 << 20) + 0x2000;
    thread::scope(|scope| {
        let first = scope.spawn(|| read(&memory, 5 << 20));
        let second = scope.spawn(|| read(&memory, position));
        // Both threads wait, and all offers have arrived.
        thread::sleep(Duration::from_millis(50));
        let never = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
        assert_eq!(served.provide_until(&never).unwrap(), Progress::Complete);
        assert_eq!(first.join().unwrap(), 0);
        assert_eq!(second.join().unwrap(), content(position));
    });
    drop(served);
    let said = other_end.join().unwrap();
    let taken = said.iter().filter_map(|said| match said {
        KilnMessage::Taken { id } => Some(*id),
        _ => None,
    });
    assert_eq!(taken.collect::<Vec<_>>(), [3, 1, 2]);
    for position in (0..SIZE).step_by(4096) {
        let is_zero = position >= (4 << 20) + 0x8000;
        let expected = if is_zero { 0 } else { content(position) };
        assert_eq!(read(&memory, position), expected, "{position:#x}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn zeros_wake_the_threads_that_wait_for_them() {
    // The first range contains a complete huge page, with some pages before and after it.
    let zeros = 0x1000..(4 << 20) - 0x2000;
    let of_server = zeros.clone();
    let memory = memory();
    let (served, other_end) = served(&memory, move |mut client| {
        client.greet().unwrap();
        // The client waits for a thread before it processes the message.
        client.receive().unwrap();
        let zeros = ServerMessage::Zeros(Part::from(of_server.clone()));
        client.send(&zeros, None).unwrap();
        let file = file();
        for (id, positions) in [(1, 0..of_server.start), (2, of_server.end..SIZE)] {
            client.send(&provide(id, positions), Some(&file)).unwrap();
        }
        listen(&mut client)
    });
    let mut served = served.unwrap();
    served.withhold().unwrap();
    thread::scope(|scope| {
        let positions = [zeros.start, 2 << 20, zeros.end - 4096];
        let waiting = positions.map(|position| {
            let memory = &memory;
            scope.spawn(move || read(memory, position))
        });
        let never = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
        assert_eq!(served.provide_until(&never).unwrap(), Progress::Complete);
        for thread in waiting {
            assert_eq!(thread.join().unwrap(), 0);
        }
    });
    drop(served);
    other_end.join().unwrap();
    for position in (0..SIZE).step_by(4096) {
        let is_zero = zeros.contains(&position);
        let expected = if is_zero { 0 } else { content(position) };
        assert_eq!(read(&memory, position), expected, "{position:#x}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_page_that_the_guest_has_returned_contains_zeros() {
    let memory = memory();
    let (served, other_end) = served(&memory, |mut client| {
        client.greet().unwrap();
        // The rest stays missing, so the transfer does not end.
        let offer = provide(1, 0..PIECE_SIZE);
        client.send(&offer, Some(&file())).unwrap();
        listen(&mut client)
    });
    let mut served = served.unwrap();
    served.withhold().unwrap();
    let stop = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
    thread::scope(|scope| {
        let pager = scope.spawn(|| served.provide_until(&stop).unwrap());
        let page = RamRange {
            start: address(0x5000),
            size: ByteSize::from_bytes(PAGE_SIZE),
        };
        for expected in [content(0x5000), 0, 0] {
            thread::scope(|readers| {
                for _ in 0..4 {
                    readers.spawn(|| assert_eq!(read(&memory, 0x5000), expected));
                }
            });
            memory.write(page.start, &7_u64).unwrap();
            memory.forget(page).unwrap();
        }
        rustix::io::write(&stop, &1_u64.to_ne_bytes()).unwrap();
        assert_eq!(pager.join().unwrap(), Progress::Stopped);
    });
    drop(served);
    other_end.join().unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn missing_memory_blocks_its_readers() {
    let memory = memory();
    let (served, other_end) = served(&memory, |mut client| {
        client.greet().unwrap();
        // The server crashes after the first request.
        client.receive().unwrap()
    });
    let mut served = served.unwrap();
    served.withhold().unwrap();
    let waiting = {
        let memory = memory.clone();
        thread::spawn(move || read(&memory, 0x1000))
    };
    let never = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
    let error = served.provide_until(&never).unwrap_err();
    assert!(
        error.to_string().contains("closed the connection"),
        "{error}"
    );
    let wanted = KilnMessage::Want(Part::from(0x1000..0x2000));
    assert_eq!(other_end.join().unwrap(), Some(wanted));
    assert!(memory.check_content().is_err());
    thread::sleep(Duration::from_millis(20));
    assert!(!waiting.is_finished());
    // The caller can read the zeros only after an explicit drop.
    drop(served);
    assert_eq!(waiting.join().unwrap(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_stop_request_ends_the_transfer() {
    let memory = memory();
    let (served, other_end) = served(&memory, |mut client| client.serve(&file()).unwrap());
    let mut served = served.unwrap();
    served.withhold().unwrap();
    let stop = eventfd(1, EventfdFlags::CLOEXEC).unwrap();
    assert_eq!(served.provide_until(&stop).unwrap(), Progress::Stopped);
    memory.check_content().unwrap();
    drop(served);
    assert_eq!(other_end.join().unwrap(), []);
}
