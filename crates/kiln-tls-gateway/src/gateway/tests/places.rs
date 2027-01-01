//! Tests with more clients than places.

use std::iter;

use super::*;

/// A client that is connected to the VM, and the end of its connection in the VM.
type Pair = (Client, UnixStream);

/// A time that no test waits for.
const NEVER: Duration = Duration::from_secs(1000);

/// Few places, which clients keep forever.
const FEW: Limits = Limits {
    newcomers: 3,
    places: 5,
    lasting: 3,
    short_time: NEVER,
    stall_time: NEVER,
};

impl Fixture {
    fn with_limits(limits: Limits) -> Self {
        Self::with(|gateway| gateway.limits = limits)
    }

    /// Connects a client to the VM.
    fn pair(&self) -> Pair {
        let mut client = self.client();
        client.write_all(b"1").unwrap();
        let mut vm = self.accept();
        assert_eq!(read_exactly(&mut vm, 1), b"1");
        (client, vm)
    }

    /// Connects clients to the VM until all places are occupied.
    fn fill(&self) -> Vec<Pair> {
        (0..FEW.places).map(|_| self.pair()).collect()
    }

    /// Sends data from the VM to a client that reads nothing, until another client is connected.
    ///
    /// A pause in the transfer does not prove that all buffers are full: the thread of the gateway
    /// may have to wait for a CPU, and the kernel can enlarge the buffers.
    fn fill_buffers_until_connection(&self, vm: &mut UnixStream) {
        vm.set_nonblocking(true).unwrap();
        let started = Instant::now();
        let pause = Timespec::try_from(Duration::from_millis(10)).unwrap();
        while poll(&mut [PollFd::new(&self.vm, PollFlags::IN)], Some(&pause)).unwrap() == 0 {
            assert!(started.elapsed() < PATIENCE, "the client keeps its place");
            // The write fails when the gateway has closed the connection.
            while vm.write(&[7; 4096]).is_ok() {}
        }
    }

    /// Connects clients that do not begin a handshake, more than the gateway keeps.
    fn silent_clients(&self) -> Vec<TcpStream> {
        let connect = |_| TcpStream::connect(self.address).unwrap();
        (0..20).map(connect).collect()
    }
}

/// Checks that data arrives in both directions.
fn converse((client, vm): &mut Pair) {
    vm.write_all(b"3").unwrap();
    assert_eq!(read_exactly(client, 1), b"3");
    client.write_all(b"4").unwrap();
    assert_eq!(read_exactly(vm, 1), b"4");
}

/// Sends a request without waiting for the VM.
fn request(client: &mut Client) {
    client.write_all(b"2").unwrap();
    client.flush().unwrap();
}

/// Checks that the client gets no place for some time. An admitted client has one much sooner.
fn assert_waiting(fixture: &Fixture) {
    thread::sleep(Duration::from_millis(200));
    fixture.vm.set_nonblocking(true).unwrap();
    let accepted = fixture.vm.accept().map(drop);
    fixture.vm.set_nonblocking(false).unwrap();
    assert_eq!(accepted.unwrap_err().kind(), ErrorKind::WouldBlock);
}

#[test]
fn idle_clients_do_not_block_others() {
    let fixture = Fixture::with_limits(FEW);
    let _silent = fixture.silent_clients();
    converse(&mut fixture.pair());
    fixture.finish();
}

#[test]
fn recent_clients_keep_their_places() {
    let fixture = Fixture::with_limits(FEW);
    let mut pairs = fixture.fill();
    let mut next = fixture.client();
    request(&mut next);
    assert_waiting(&fixture);
    pairs.iter_mut().for_each(converse);
    // A client that has all data of the VM can be replaced, although it is still connected.
    let (_ended, vm) = pairs.pop().unwrap();
    drop(vm);
    assert_eq!(read_exactly(&mut fixture.accept(), 1), b"2");
    pairs.iter_mut().for_each(converse);
    // No connection outlives the process that has it.
    drop(pairs);
    fixture.finish();
}

#[test]
fn as_many_lasting_clients_as_permitted_keep_their_places() {
    let fixture = Fixture::with_limits(Limits {
        lasting: FEW.places,
        short_time: Duration::ZERO,
        ..FEW
    });
    let mut pairs = fixture.fill();
    let mut next = fixture.client();
    request(&mut next);
    assert_waiting(&fixture);
    pairs.iter_mut().for_each(converse);
    drop(pairs);
    assert_eq!(read_exactly(&mut fixture.accept(), 1), b"2");
    fixture.finish();
}

#[test]
fn a_new_client_gets_the_place_of_the_most_idle_lasting_one() {
    let short_time = Duration::from_millis(500);
    let fixture = Fixture::with_limits(Limits { short_time, ..FEW });
    let mut pairs = fixture.fill();
    for (index, pair) in pairs.iter_mut().enumerate() {
        if index != 2 {
            converse(pair);
        }
    }
    let mut next = fixture.client();
    request(&mut next);
    let mut next = (next, fixture.accept());
    assert_eq!(read_exactly(&mut next.1, 1), b"2");
    converse(&mut next);

    let (mut client, mut vm) = pairs.remove(2);
    assert_eq!(vm.read(&mut [0]).unwrap(), 0);
    // The client can distinguish this from the end of the data.
    let end = client.read(&mut [0]).unwrap_err();
    assert_eq!(end.kind(), ErrorKind::UnexpectedEof);
    pairs.iter_mut().for_each(converse);
    drop((pairs, next));
    fixture.finish();
}

#[test]
fn a_client_without_a_certificate_replaces_no_connected_one() {
    let fixture = Fixture::with_limits(Limits {
        lasting: 0,
        short_time: Duration::ZERO,
        stall_time: Duration::ZERO,
        ..FEW
    });
    let mut pairs = fixture.fill();
    let _silent = fixture.silent_clients();
    thread::sleep(Duration::from_millis(100));
    pairs.iter_mut().for_each(converse);
    drop(pairs);
    fixture.finish();
}

#[test]
fn a_client_that_waits_for_a_place_is_not_replaced() {
    let fixture = Fixture::with_limits(FEW);
    let mut pairs = fixture.fill();
    let mut waiting = fixture.client();
    request(&mut waiting);
    assert_waiting(&fixture);
    let _silent = fixture.silent_clients();
    thread::sleep(Duration::from_millis(100));
    drop(pairs.pop());
    assert_eq!(read_exactly(&mut fixture.accept(), 1), b"2");
    drop(pairs);
    fixture.finish();
}

#[test]
fn a_client_that_reads_nothing_can_be_replaced() {
    let stall_time = Duration::from_millis(300);
    let fixture = Fixture::with_limits(Limits { stall_time, ..FEW });
    let mut pairs = fixture.fill();
    let mut next = fixture.client();
    request(&mut next);
    fixture.fill_buffers_until_connection(&mut pairs[1].1);
    assert_eq!(read_exactly(&mut fixture.accept(), 1), b"2");
    pairs.remove(1);
    pairs.iter_mut().for_each(converse);
    drop(pairs);
    fixture.finish();
}

/// A suspended VM process, for example, accepts no connections.
#[test]
fn a_vm_with_a_full_accept_queue_does_not_block_connected_clients() {
    let fixture = Fixture::new();
    let mut pair = fixture.pair();
    // This replaces the length of the queue, which is the maximum of the host.
    rustix::net::listen(&fixture.vm, 1).unwrap();
    let path = fixture.vm.local_addr().unwrap();
    let path = path.as_pathname().unwrap();
    let queued: Vec<_> = iter::from_fn(|| connect_now(path).ok()).collect();

    let mut next = fixture.client();
    request(&mut next);
    thread::sleep(Duration::from_millis(200));
    converse(&mut pair);
    for _ in queued {
        fixture.accept();
    }
    let mut next = (next, fixture.accept());
    assert_eq!(read_exactly(&mut next.1, 1), b"2");
    converse(&mut next);
    drop((pair, next));
    fixture.finish();
}
