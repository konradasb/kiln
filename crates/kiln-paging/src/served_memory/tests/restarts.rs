//! Tests with a server that ends while memory is missing, and with its successors.

use std::path::PathBuf;
use std::thread::JoinHandle;
use std::{env, fs, process};

use kiln_memory_protocol::{MemoryIdentity, MemoryServer};

use super::*;

/// The time for which a server is absent in some tests. It exceeds the interval between two
/// attempts to connect.
const ABSENCE: Duration = Duration::from_millis(250);

/// A path for the sockets of consecutive servers.
struct Address(PathBuf);

impl Address {
    fn new(name: &str) -> Self {
        let name = format!("kiln-restarts-{name}-{}", process::id());
        Self(env::temp_dir().join(name))
    }

    /// Runs this function for the next client. Like after a crash, the socket stays in place.
    fn serve<T>(&self, serve: impl FnOnce(Client) -> T) -> T {
        let _ = fs::remove_file(&self.0);
        let server = MemoryServer::listen(&self.0).unwrap();
        serve(server.accept().unwrap())
    }

    /// Runs this function with the address in another thread, and connects to it.
    fn connect<T: Send + 'static>(
        self,
        timeout: Duration,
        serve: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> (GuestMemory, ServedMemory, JoinHandle<T>) {
        let path = self.0.clone();
        let servers = thread::spawn(move || serve(&self));
        while !path.exists() {
            thread::yield_now();
        }
        let memory = memory();
        // The server binds the socket shortly before it listens.
        let served = loop {
            match ServedMemory::connect(&memory, "web", ServerSocket::Path(&path), timeout) {
                Err(error) if error.to_string().contains("refused") => thread::yield_now(),
                served => break served.unwrap(),
            }
        };
        assert!(served.can_reconnect());
        (memory, served, servers)
    }
}

impl Drop for Address {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Returns the memory of all servers in these tests.
fn identity() -> MemoryIdentity {
    MemoryIdentity {
        memory_bytes: SIZE,
        identity: "web-1".to_owned(),
    }
}

/// Returns the versions that a client offers.
fn versions(hello: &KilnMessage) -> &[u32] {
    match hello {
        KilnMessage::Hello { versions, .. } => versions,
        other => unreachable!("{other:?}"),
    }
}

/// Provides all wanted memory in one offer. Returns all messages of the client.
fn provide_wanted(client: &mut Client, file: &File) -> Vec<KilnMessage> {
    let mut said = Vec::new();
    while let Some(message) = client.receive().unwrap() {
        if let KilnMessage::Want(Part { position, size }) = message {
            let offer = provide(position, position..position + size);
            client.send(&offer, Some(file)).unwrap();
        }
        said.push(message);
    }
    said
}

#[test]
fn another_server_provides_the_rest() {
    let address = Address::new("rest");
    let (memory, mut served, servers) = address.connect(TIMEOUT, |address| {
        let file = file();
        address.serve(|mut client| {
            let hello = client.greet_as(identity()).unwrap();
            assert_eq!(versions(&hello), [1, 2]);
            client
                .send(&provide(1, 0..PIECE_SIZE), Some(&file))
                .unwrap();
            while client.receive().unwrap() != Some(KilnMessage::Taken { id: 1 }) {}
        });
        thread::sleep(ABSENCE);
        address.serve(|mut client| {
            let hello = client.greet_as(identity()).unwrap();
            assert_eq!(versions(&hello), [2]);
            provide_wanted(&mut client, &file)
        })
    });
    served.expect([0..4096, SIZE - 4096..SIZE]);
    served.provide_all().unwrap();
    for position in (0..SIZE).step_by(4096) {
        assert_eq!(read(&memory, position), content(position));
    }
    drop(served);
    let part = |start| Part {
        position: start,
        size: PIECE_SIZE,
    };
    let said = [
        KilnMessage::Present {
            ranges: vec![part(0)],
        },
        KilnMessage::Want(Part::from(PIECE_SIZE..SIZE)),
        KilnMessage::Soon {
            ranges: vec![part(2 * PIECE_SIZE)],
        },
        KilnMessage::Taken { id: PIECE_SIZE },
        KilnMessage::Complete {},
    ];
    assert_eq!(servers.join().unwrap(), said);
}

#[test]
fn unread_offers_of_a_lost_server_are_not_used() {
    let address = Address::new("offers");
    let (sender, has_ended) = channel();
    let (memory, mut served, servers) = address.connect(TIMEOUT, move |address| {
        address.serve(|mut client| {
            client.greet_as(identity()).unwrap();
            // The next server can use the space of this file for other content.
            let reused = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
            reused.set_len(SIZE).unwrap();
            client.send(&provide(1, 0..SIZE), Some(&reused)).unwrap();
        });
        sender.send(()).unwrap();
        address.serve(|mut client| {
            client.greet_as(identity()).unwrap();
            provide_wanted(&mut client, &file())
        })
    });
    // The offer and the end of the connection arrive together.
    has_ended.recv().unwrap();
    served.provide_all().unwrap();
    for position in (0..SIZE).step_by(4096) {
        assert_eq!(read(&memory, position), content(position));
    }
    drop(served);
    let said = servers.join().unwrap();
    assert_eq!(said.first(), Some(&KilnMessage::Want(Part::from(0..SIZE))));
}

/// A slow disk can delay the copy of an offer beyond the time limit of the server.
#[test]
fn the_wait_of_an_offer_does_not_shorten_that_for_another_server() {
    let timeout = 4 * ABSENCE;
    let address = Address::new("delayed");
    let (sender, is_late) = channel();
    let (memory, mut served, servers) = address.connect(timeout, move |address| {
        let file = file();
        address.serve(|mut client| {
            client.greet_as(identity()).unwrap();
            client.send(&provide(1, 0..SIZE), Some(&file)).unwrap();
            is_late.recv().unwrap();
        });
        thread::sleep(ABSENCE);
        address.serve(|mut client| {
            client.greet_as(identity()).unwrap();
            provide_wanted(&mut client, &file)
        });
    });
    served.want(0..SIZE);
    while !served.schedule.has_offers() {
        served.receive().unwrap();
    }
    thread::sleep(timeout);
    served.check_patience().unwrap();
    sender.send(()).unwrap();
    while served.schedule.has_offers() {
        served.receive().unwrap();
    }
    served.provide_all().unwrap();
    assert_eq!(read(&memory, 0x5000), content(0x5000));
    drop(served);
    servers.join().unwrap();
}

#[test]
fn another_server_must_provide_the_same_memory() {
    let check = |answer: ServerMessage, expected: &str| {
        let address = Address::new("other");
        let (_, mut served, servers) = address.connect(TIMEOUT, move |address| {
            address.serve(|mut client| client.greet_as(identity()).unwrap());
            address.serve(|mut client| {
                client.receive().unwrap();
                client.send(&answer, None).unwrap();
                listen(&mut client)
            })
        });
        let error = served.provide_all().unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        drop(served);
        let said = servers.join().unwrap();
        // A server that has failed itself receives this message too.
        let Some(KilnMessage::Failed(Failure { message })) = said.last() else {
            panic!("{said:?}");
        };
        assert!(message.contains(expected), "{message}");
    };
    let welcome = |version, memory| ServerMessage::Welcome { version, memory };
    let other = MemoryIdentity {
        identity: "web-2\u{1b}".to_owned(),
        ..identity()
    };
    let smaller = MemoryIdentity {
        memory_bytes: SIZE - 4096,
        ..identity()
    };
    let nameless = MemoryIdentity {
        identity: String::new(),
        ..identity()
    };
    let failure = ServerMessage::Failed(Failure {
        message: "no chunk".to_owned(),
    });
    check(welcome(2, Some(other)), "`web-2 ` instead of `web-1`");
    check(welcome(2, Some(smaller)), "instead of 6291456");
    check(welcome(2, Some(nameless)), "without a valid identity");
    check(welcome(2, None), "without a valid identity");
    // The first version does not support this.
    check(welcome(1, None), "the selected version was not offered");
    check(failure, "failed: no chunk");
    let early = ServerMessage::Zeros(Part::from(0..SIZE));
    check(early, "the first message is not `welcome`");
}

#[test]
fn the_guest_does_not_wait_forever_for_another_server() {
    let timeout = 2 * ABSENCE;
    let address = Address::new("absent");
    let (_, mut served, servers) = address.connect(timeout, |address| {
        address.serve(|mut client| client.greet_as(identity()).unwrap());
    });
    servers.join().unwrap();
    let started = Instant::now();
    let error = served.provide_all().unwrap_err().to_string();
    assert!(started.elapsed() >= timeout);
    assert!(error.contains("has not returned"), "{error}");
    assert!(error.contains("cannot connect"), "{error}");

    // Servers that end immediately do not extend the time.
    let address = Address::new("unstable");
    let (_, mut served, servers) = address.connect(timeout, move |address| {
        let _ = fs::remove_file(&address.0);
        let listener = MemoryServer::listen(&address.0).unwrap();
        let started = Instant::now();
        let mut count = 0;
        // The last attempts are within the time limit of the client.
        while started.elapsed() < timeout / 2 {
            listener.accept().unwrap().greet_as(identity()).unwrap();
            count += 1;
        }
        count
    });
    let started = Instant::now();
    let error = served.provide_all().unwrap_err().to_string();
    assert!(error.contains("has not returned"), "{error}");
    assert!(started.elapsed() < 2 * timeout);
    assert!(servers.join().unwrap() > 1);
}

#[test]
fn a_silent_server_is_an_error_for_a_waiting_guest() {
    let address = Address::new("silent");
    let (_, mut served, servers) = address.connect(2 * ABSENCE, |address| {
        address.serve(|mut client| client.greet_as(identity()).unwrap());
        address.serve(|mut client| listen(&mut client))
    });
    let error = served.provide_all().unwrap_err().to_string();
    assert!(error.contains("did not respond within"), "{error}");
    drop(served);
    let said = servers.join().unwrap();
    assert!(matches!(
        said[..],
        [KilnMessage::Hello { .. }, KilnMessage::Failed(_)]
    ));
}

#[test]
#[ignore = "needs a lab host"]
fn a_silent_server_is_left_for_another_one() {
    let address = Address::new("left");
    let (memory, mut served, servers) = address.connect(2 * ABSENCE, |address| {
        address.serve(|mut client| client.greet_as(identity()).unwrap());
        // This ends when the client has closed the connection.
        let said = address.serve(|mut client| listen(&mut client));
        address.serve(|mut client| {
            client.greet_as(identity()).unwrap();
            client.send(&provide(1, 0..SIZE), Some(&file())).unwrap();
            listen(&mut client);
        });
        said
    });
    served.withhold().unwrap();
    // No thread waits for memory, so there is no time limit for the whole transfer.
    let never = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
    assert_eq!(served.provide_until(&never).unwrap(), Progress::Complete);
    assert_eq!(read(&memory, 0x5000), content(0x5000));
    drop(served);
    assert_eq!(servers.join().unwrap().len(), 1);
}

#[test]
fn a_passed_connection_cannot_be_replaced() {
    let (served, other_end) = served(&memory(), |mut client| client.greet_as(identity()).unwrap());
    let mut served = served.unwrap();
    assert!(!served.can_reconnect());
    assert_eq!(versions(&other_end.join().unwrap()), [1]);
    let error = served.provide_all().unwrap_err().to_string();
    assert!(error.ends_with("closed the connection"), "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_waiting_thread_continues_with_another_server() {
    let address = Address::new("waiting");
    let (memory, mut served, servers) = address.connect(TIMEOUT, |address| {
        address.serve(|mut client| {
            client.greet_as(identity()).unwrap();
            client.receive().unwrap()
        });
        thread::sleep(ABSENCE);
        address.serve(|mut client| {
            client.greet_as(identity()).unwrap();
            provide_wanted(&mut client, &file())
        })
    });
    served.withhold().unwrap();
    let stop = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
    thread::scope(|scope| {
        let pager = scope.spawn(|| served.provide_until(&stop));
        assert_eq!(read(&memory, 0x1000), content(0x1000));
        memory.check_content().unwrap();
        rustix::io::write(&stop, &1_u64.to_ne_bytes()).unwrap();
        assert_eq!(pager.join().unwrap().unwrap(), Progress::Stopped);
    });
    drop(served);
    let said = servers.join().unwrap();
    let wanted = KilnMessage::Want(Part::from(0x1000..0x2000));
    assert_eq!(said.first(), Some(&wanted));
}

#[test]
#[ignore = "needs a lab host"]
fn a_stop_request_does_not_wait_for_another_server() {
    let address = Address::new("stop");
    let (memory, mut served, servers) = address.connect(TIMEOUT, |address| {
        address.serve(|mut client| client.greet_as(identity()).unwrap());
    });
    served.withhold().unwrap();
    servers.join().unwrap();
    let waiting = {
        let memory = memory.clone();
        thread::spawn(move || read(&memory, 0x1000))
    };
    let stop = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
    thread::scope(|scope| {
        let pager = scope.spawn(|| served.provide_until(&stop));
        thread::sleep(ABSENCE);
        assert!(!pager.is_finished());
        let started = Instant::now();
        rustix::io::write(&stop, &1_u64.to_ne_bytes()).unwrap();
        assert_eq!(pager.join().unwrap().unwrap(), Progress::Stopped);
        assert!(started.elapsed() < Duration::from_secs(1));
    });
    memory.check_content().unwrap();
    assert!(!waiting.is_finished());
    drop(served);
    waiting.join().unwrap();
}
