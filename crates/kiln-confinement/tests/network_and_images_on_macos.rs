//! Tests of the confinement of the processes that download and convert container images, and that
//! export traces, on macOS.
//!
//! The confinement applies to a whole process and cannot be removed. Each test therefore runs in a
//! fork of the test program.
#![cfg(target_os = "macos")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "`fork` is unsafe")]

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;

use kiln_confinement::{Confinement, ThreadKind};
use kiln_test_files::TestDirectory;
use rustix::process::{Signal, WaitOptions, WaitStatus, getppid, test_kill_process, waitpid};

/// Runs a test in a new process with these rules. The process can use the files in `kept`.
fn when_confined(rules: &Confinement, kept: &[&File], test: impl FnOnce()) {
    let kept: Vec<_> = kept.iter().map(|file| file.as_raw_fd()).collect();
    // SAFETY: the allocator of the tests supports forks, and the child uses no value of another
    // thread. Of the open files, it uses only those that it keeps.
    let child = unsafe {
        kiln_fork::fork(&kept, || {
            rules.apply().unwrap();
            test();
            0
        })
    };
    let (_, status) = waitpid(Some(child.unwrap()), WaitOptions::empty())
        .unwrap()
        .unwrap();
    assert_eq!(WaitStatus::exit_status(status), Some(0));
}

/// Attempts what none of the processes may do.
fn attempts(directory: &TestDirectory) -> Vec<(&'static str, io::Result<()>)> {
    let parent = getppid().unwrap();
    vec![
        ("a file", File::open("/etc/passwd").map(drop)),
        (
            "a file of the user",
            File::open(directory.join("secret")).map(drop),
        ),
        ("a new file", fs::write(directory.join("new"), "")),
        ("a removal", fs::remove_file(directory.join("secret"))),
        (
            "a program",
            Command::new("/usr/bin/true").status().map(drop),
        ),
        (
            "a Unix socket",
            UnixStream::connect(directory.join("socket")).map(drop),
        ),
        ("a server", TcpListener::bind("127.0.0.1:0").map(drop)),
        (
            "a datagram",
            UdpSocket::bind("127.0.0.1:0")
                .and_then(|socket| socket.send_to(b"content", "127.0.0.1:9"))
                .map(drop),
        ),
        (
            "a signal",
            test_kill_process(parent)
                .and_then(|()| rustix::process::kill_process(parent, Signal::CONT))
                .map_err(io::Error::from),
        ),
    ]
}

/// Checks that each attempt is denied.
fn assert_denied(attempts: Vec<(&'static str, io::Result<()>)>) {
    for (name, result) in attempts {
        let kind = result.map_err(|error| error.kind());
        assert_eq!(kind, Err(ErrorKind::PermissionDenied), "{name}");
    }
}

/// Returns a directory with a file and a Unix socket.
fn files() -> (TestDirectory, UnixListener) {
    let directory = TestDirectory::new("images");
    fs::write(directory.join("secret"), "content").unwrap();
    let listener = UnixListener::bind(directory.join("socket")).unwrap();
    (directory, listener)
}

#[test]
fn a_conversion_uses_only_open_files() {
    let (directory, _listener) = files();
    let input = File::open(directory.join("secret")).unwrap();
    let output = File::create(directory.join("output")).unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = server.local_addr().unwrap();
    let rules = Confinement::new(ThreadKind::ImageConverter).unwrap();
    when_confined(&rules, &[&input, &output], || {
        assert_denied(attempts(&directory));
        assert_denied(vec![(
            "a connection",
            TcpStream::connect(address).map(drop),
        )]);
        let mut content = Vec::new();
        (&input).read_to_end(&mut content).unwrap();
        (&output).write_all(&content).unwrap();
        // The conversion uses several threads.
        std::thread::spawn(|| ()).join().unwrap();
    });
    assert_eq!(fs::read(directory.join("output")).unwrap(), b"content");
}

#[test]
fn a_download_only_connects_to_servers() {
    let (directory, _listener) = files();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let rules = Confinement::new(ThreadKind::ImageDownloader).unwrap();
    when_confined(&rules, &[], || {
        assert_denied(attempts(&directory));
        // The name service of the system answers this request without a network.
        let mut addresses = ("localhost", port).to_socket_addrs().unwrap();
        let address = addresses.find(std::net::SocketAddr::is_ipv4).unwrap();
        TcpStream::connect(address).unwrap();
    });
    server.accept().unwrap();
}

#[test]
fn an_exporter_only_connects_to_its_collector() {
    let (directory, _listener) = files();
    let collector = UnixListener::bind(directory.join("collector")).unwrap();
    let servers = [(); 2].map(|()| TcpListener::bind("127.0.0.1:0").unwrap());
    let addresses = servers
        .each_ref()
        .map(|server| server.local_addr().unwrap());
    let rules = || Confinement::new(ThreadKind::TraceExporter).unwrap();

    let of_port = rules().allow_connections(addresses[0].port()).unwrap();
    when_confined(&of_port, &[], || {
        assert_denied(attempts(&directory));
        let other = TcpStream::connect(addresses[1]).map(drop);
        assert_denied(vec![("another port", other)]);
        TcpStream::connect(addresses[0]).unwrap();
    });
    servers[0].accept().unwrap();

    let path = directory.join("collector");
    let of_socket = rules().allow_host_socket(&path).unwrap();
    when_confined(&of_socket, &[], || {
        assert_denied(attempts(&directory));
        let other = TcpStream::connect(addresses[0]).map(drop);
        assert_denied(vec![("a port", other)]);
        UnixStream::connect(&path).unwrap();
    });
    collector.accept().unwrap();
}
