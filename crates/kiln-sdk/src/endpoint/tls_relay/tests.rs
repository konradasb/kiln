//! Tests with a TLS server in the same process.

use std::net::TcpListener;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use kiln_test_files::TestDirectory;
use kiln_tls::TestAuthority;
use rustls::{ServerConnection, StreamOwned};

use super::*;
use crate::endpoint::remote::RemoteHost;
use crate::timed_stream::Limits;

/// The TLS connection of the host.
type HostStream = StreamOwned<ServerConnection, TcpStream>;

/// Starts a relay to a host that handles the connection with `handle`.
fn start_with<T: Send + 'static>(
    name: &str,
    handle: impl FnOnce(HostStream) -> T + Send + 'static,
) -> (UnixStream, thread::JoinHandle<T>) {
    let directory = TestDirectory::new(&format!("relay-{name}"));
    let authority = TestAuthority::default();
    let config = authority.write_host_credentials(&directory);
    let config = config.server_config().unwrap();
    let credentials = authority.write_client_credentials(&directory);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let host = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let tls = ServerConnection::new(Arc::new(config)).unwrap();
        handle(StreamOwned::new(tls, stream))
    });
    let remote = RemoteHost::new(&address, &credentials).unwrap();
    let stream = remote.connect(Limits::default()).unwrap();
    (start(stream).unwrap(), host)
}

/// Receives data until its end, and returns its size. The network is full almost until then,
/// because the host reads slowly.
fn receive_all(stream: &mut HostStream) -> io::Result<usize> {
    let mut size = 0;
    loop {
        thread::sleep(Duration::from_millis(1));
        match stream.read(&mut [0; PIECE_SIZE])? {
            0 => return Ok(size),
            count => size += count,
        }
    }
}

/// Writes until all buffers are full for a while, and returns the number of accepted bytes.
fn fill(mut user: &UnixStream) -> usize {
    user.set_nonblocking(true).unwrap();
    let content = vec![1; 100_000];
    let (mut size, mut last_success) = (0, Instant::now());
    while last_success.elapsed() < Duration::from_millis(50) {
        match user.write(&content) {
            Ok(count) => {
                size += count;
                last_success = Instant::now();
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => panic!("{error}"),
        }
    }
    size
}

#[test]
fn the_host_receives_all_data_of_a_user_that_has_left() {
    let (leave, left) = mpsc::channel::<()>();
    let (user, host) = start_with("left", move |mut stream| {
        stream.conn.complete_io(&mut stream.sock).unwrap();
        left.recv().unwrap();
        receive_all(&mut stream)
    });
    let sent = fill(&user);
    drop(user);
    // The relay notices that before the host reads.
    thread::sleep(Duration::from_millis(50));
    leave.send(()).unwrap();
    assert_eq!(host.join().unwrap().unwrap(), sent);
}

#[test]
fn unread_output_does_not_discard_the_input() {
    let (leave, left) = mpsc::channel::<()>();
    let (user, host) = start_with("unread", move |mut stream| {
        stream.write_all(&[2; PIECE_SIZE]).unwrap();
        stream.flush().unwrap();
        left.recv().unwrap();
        receive_all(&mut stream)
    });
    let sent = fill(&user);
    drop(user);
    thread::sleep(Duration::from_millis(50));
    leave.send(()).unwrap();
    assert_eq!(host.join().unwrap().unwrap(), sent);
}

/// Prints until the end of the input, and returns the size of the input. A failed write does not
/// prevent the reception of the rest.
fn print_and_receive(stream: HostStream) -> io::Result<usize> {
    let (mut tls, mut network) = (stream.conn, stream.sock);
    let mut size = 0;
    loop {
        let _ = tls.writer().write(b"output");
        while tls.wants_write() && tls.write_tls(&mut network).is_ok() {}
        thread::sleep(Duration::from_millis(1));
        if tls.read_tls(&mut network)? == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        tls.process_new_packets().map_err(io::Error::other)?;
        loop {
            match tls.reader().read(&mut [0; PIECE_SIZE]) {
                Ok(0) => return Ok(size),
                Ok(count) => size += count,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
    }
}

#[test]
fn a_host_that_still_prints_receives_the_input() {
    let (leave, left) = mpsc::channel::<()>();
    let (user, host) = start_with("prints", move |mut stream| {
        stream.conn.complete_io(&mut stream.sock).unwrap();
        left.recv().unwrap();
        print_and_receive(stream)
    });
    let sent = fill(&user);
    drop(user);
    thread::sleep(Duration::from_millis(50));
    leave.send(()).unwrap();
    assert_eq!(host.join().unwrap().unwrap(), sent);
}

#[test]
fn the_connection_ends_after_the_user_although_the_host_is_silent() {
    let (user, host) = start_with("silent", |mut stream| {
        assert_eq!(stream.read(&mut [0; PIECE_SIZE]).unwrap(), 0);
        // The end of the TLS stream is only that of the input.
        let limit = Some(Duration::from_millis(50));
        stream.sock.set_read_timeout(limit).unwrap();
        let error = stream.sock.read(&mut [0; PIECE_SIZE]).unwrap_err();
        assert!(is_temporary(&error), "{error}");
        stream
            .sock
            .set_read_timeout(Some(DELIVERY_TIMEOUT))
            .unwrap();
        stream.sock.read(&mut [0; PIECE_SIZE])
    });
    user.shutdown(Shutdown::Write).unwrap();
    thread::sleep(Duration::from_millis(200));
    drop(user);
    assert_eq!(host.join().unwrap().unwrap(), 0);
}
