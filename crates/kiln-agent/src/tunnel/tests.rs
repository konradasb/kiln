//! Tests with a simulated host and a real TCP server.

use std::io::Write;
use std::net::TcpListener;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::thread::JoinHandle;

use kiln_agent_protocol::{Refusal, Request};
use rustix::fs::{Mode, OFlags, open};

use super::*;
use crate::server::Services;
use crate::service::serve;

/// A size that exceeds all socket buffers.
const LARGE: usize = 20_000_000;

/// Starts a server, which handles one connection, and connects to it through the agent. Returns the
/// end of the host, after the first response.
fn connect_to<T: Send + 'static>(
    handle: impl FnOnce(TcpStream) -> T + Send + 'static,
) -> (UnixStream, JoinHandle<T>) {
    connect_to_server_at("127.0.0.1:0", handle)
}

fn connect_to_server_at<T: Send + 'static>(
    address: &str,
    handle: impl FnOnce(TcpStream) -> T + Send + 'static,
) -> (UnixStream, JoinHandle<T>) {
    let listener = TcpListener::bind(address).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || handle(listener.accept().unwrap().0));
    let host = request(port);
    assert_eq!(next(&host), Some(FromGuest::Connected));
    (host, server)
}

/// Sends a request for a connection to a port.
fn request(port: u16) -> UnixStream {
    let (host, guest) = UnixStream::pair().unwrap();
    thread::spawn(move || serve(&File::from(OwnedFd::from(guest)), &Services::default()).unwrap());
    write(&host, &FromHost::Request(Request::Connect { port }));
    host
}

fn write(mut host: &UnixStream, message: &FromHost) {
    message.write(&mut host).unwrap();
}

fn next(mut host: &UnixStream) -> Option<FromGuest> {
    FromGuest::read(&mut host).unwrap()
}

/// Receives data until its end, and returns its size.
fn size_of_output(host: &UnixStream) -> usize {
    let mut size = 0;
    loop {
        match next(host) {
            Some(FromGuest::Output(content)) if content.is_empty() => return size,
            Some(FromGuest::Output(content)) => size += content.len(),
            other => panic!("{other:?}"),
        }
    }
}

fn reason(message: Option<FromGuest>) -> Reason {
    match message {
        Some(FromGuest::Refused(Refusal { reason, .. })) => reason,
        other => panic!("{other:?}"),
    }
}

/// Reads until the end of the data, and returns its size.
fn read_all(mut stream: &TcpStream) -> io::Result<usize> {
    let mut content = Vec::new();
    stream.read_to_end(&mut content)?;
    Ok(content.len())
}

#[test]
fn the_host_can_end_its_data_first() {
    let (host, server) = connect_to(|mut stream| {
        let size = read_all(&stream).unwrap();
        stream.write_all(&vec![1; LARGE]).unwrap();
        size
    });
    for _ in 0..100 {
        write(&host, &FromHost::Input(vec![0; 50_000]));
    }
    write(&host, &FromHost::Input(Vec::new()));
    assert_eq!(size_of_output(&host), LARGE);
    assert_eq!(server.join().unwrap(), 5_000_000);
    assert_eq!(next(&host), Some(FromGuest::Ended(Ending::Exited(0))));
}

#[test]
fn the_server_can_end_its_data_first() {
    let (host, server) = connect_to(|mut stream| {
        stream.write_all(b"hello").unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        read_all(&stream).unwrap()
    });
    assert_eq!(size_of_output(&host), 5);
    for _ in 0..100 {
        write(&host, &FromHost::Input(vec![0; 50_000]));
    }
    write(&host, &FromHost::Input(Vec::new()));
    assert_eq!(server.join().unwrap(), 5_000_000);
    assert_eq!(next(&host), Some(FromGuest::Ended(Ending::Exited(0))));
}

#[test]
fn a_side_that_does_not_read_does_not_stop_the_other_direction() {
    let (host, server) = connect_to(|stream| {
        let size = thread::scope(|scope| {
            let writer = scope.spawn(|| (&stream).write_all(&vec![1; LARGE]));
            let size = read_all(&stream).unwrap();
            writer.join().unwrap().unwrap();
            size
        });
        drop(stream);
        size
    });
    // The host reads nothing until the server has received everything.
    for _ in 0..400 {
        write(&host, &FromHost::Input(vec![0; 50_000]));
    }
    write(&host, &FromHost::Input(Vec::new()));
    assert_eq!(size_of_output(&host), LARGE);
    assert_eq!(server.join().unwrap(), 20_000_000);
}

#[test]
fn the_server_receives_all_data_of_a_host_that_has_left() {
    let (host, server) = connect_to(|stream| {
        thread::sleep(Duration::from_millis(50));
        read_all(&stream).unwrap()
    });
    for _ in 0..200 {
        write(&host, &FromHost::Input(vec![0; 50_000]));
    }
    write(&host, &FromHost::Input(Vec::new()));
    drop(host);
    assert_eq!(server.join().unwrap(), 10_000_000);
}

#[test]
fn an_incomplete_message_does_not_look_like_the_end() {
    let (mut host, server) = connect_to(|stream| read_all(&stream));
    write(&host, &FromHost::Input(b"complete".to_vec()));
    host.write_all(b"\x04\x09\0\0\0half").unwrap();
    drop(host);
    let error = server.join().unwrap().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionReset);
}

#[test]
fn a_host_that_leaves_without_the_end_does_not_look_complete() {
    let (host, server) = connect_to(|stream| read_all(&stream));
    write(&host, &FromHost::Input(b"half".to_vec()));
    drop(host);
    let error = server.join().unwrap().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionReset);
}

#[test]
fn an_aborted_connection_does_not_look_complete() {
    let (host, _server) = connect_to(|mut stream| {
        stream.read_exact(&mut [0]).unwrap();
        stream.write_all(b"hel").unwrap();
        sockopt::set_socket_linger(&stream, Some(Duration::ZERO)).unwrap();
    });
    write(&host, &FromHost::Input(b"x".to_vec()));
    let mut last = next(&host);
    // The reset can overtake the data in the buffers of the kernel.
    if last == Some(FromGuest::Output(b"hel".to_vec())) {
        last = next(&host);
    }
    assert_eq!(reason(last), Reason::ConnectionReset);
}

#[test]
fn a_reset_that_a_write_finds_is_reported() {
    for _ in 0..50 {
        let (connected, is_connected) = mpsc::channel();
        let (host, server) = connect_to(move |stream| {
            sockopt::set_socket_linger(&stream, Some(Duration::ZERO)).unwrap();
            // An earlier reset would be reported instead of the connection.
            is_connected.recv().unwrap();
            thread::sleep(Duration::from_millis(1));
        });
        connected.send(()).unwrap();
        let writer = host.try_clone().unwrap();
        let writer = thread::spawn(move || {
            // The agent discards the data after the reset, and closes the connection at the end.
            while FromHost::Input(vec![0; 100]).write(&mut &writer).is_ok() {}
        });
        assert_eq!(reason(next(&host)), Reason::ConnectionReset);
        server.join().unwrap();
        host.shutdown(Shutdown::Both).unwrap();
        writer.join().unwrap();
    }
}

#[test]
fn a_server_that_leaves_ends_the_connection() {
    let (host, server) = connect_to(|mut stream| {
        stream.read_exact(&mut [0; 5]).unwrap();
        stream.write_all(b"bye").unwrap();
    });
    write(&host, &FromHost::Input(b"hello".to_vec()));
    assert_eq!(size_of_output(&host), 3);
    server.join().unwrap();
    // The host never ends its data, but the server accepts nothing any more.
    write(&host, &FromHost::Input(b"more".to_vec()));
    write(&host, &FromHost::Input(b"more".to_vec()));
    let writer = host.try_clone().unwrap();
    thread::spawn(move || {
        while FromHost::Input(vec![0; 100]).write(&mut &writer).is_ok() {
            thread::sleep(Duration::from_millis(1));
        }
    });
    assert_eq!(next(&host), Some(FromGuest::Ended(Ending::Exited(0))));
    host.shutdown(Shutdown::Both).unwrap();
}

#[test]
fn a_closed_port_has_a_reason_of_its_own() {
    // Ports for other tests are never this low.
    for port in [0, 1] {
        assert_eq!(reason(next(&request(port))), Reason::PortClosed);
    }
}

#[test]
fn a_server_can_listen_on_the_ipv6_address_only() {
    let has_ipv6 = open("/proc/net/if_inet6", OFlags::RDONLY, Mode::empty()).is_ok();
    if !has_ipv6 || TcpListener::bind("[::1]:0").is_err() {
        return;
    }
    let (host, _server) = connect_to_server_at("[::1]:0", drop);
    assert_eq!(size_of_output(&host), 0);
}

#[test]
fn other_messages_are_invalid() {
    let (host, server) = connect_to(|stream| read_all(&stream));
    let port = 1;
    write(&host, &FromHost::Request(Request::Connect { port }));
    let last = std::iter::from_fn(|| next(&host)).last();
    assert_eq!(reason(last), Reason::InvalidRequest);
    server.join().unwrap().unwrap_err();
}

/// The kernel can choose the port of the missing server for the connection itself. Linux tries the
/// 14,116 even ports of its range in turn, except those that another program uses.
#[test]
fn a_port_without_a_server_does_not_connect_to_itself() {
    for port in [40_000, 45_678] {
        for _ in 0..15_000 {
            assert!(Server::connect(port).is_err());
        }
    }
}
