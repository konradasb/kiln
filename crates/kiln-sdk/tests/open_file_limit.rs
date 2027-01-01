//! A request with files at the limit of open files of the server. This is a separate test program,
//! because the limit applies to the whole process.

use std::fs::File;
use std::io::{Read, pipe};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixStream;

use kiln_api::{Server, SimulatedService, SnapshotFormats, Version};
use kiln_error_codes::ErrorCode;
use kiln_test_files::TestDirectory;
use kiln_unix_socket::send_with_files;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

#[test]
fn the_server_reports_that_it_cannot_receive_the_files() {
    let directory = TestDirectory::new("limit");
    let socket = directory.join("api");
    let version = Version::new("1.2.3", &[], SnapshotFormats::default());
    let mut server = Server::bind(&socket, version).unwrap();
    let service = &mut SimulatedService::default();
    let mut client = UnixStream::connect(&socket).unwrap();
    let mut next_client = UnixStream::connect(&socket).unwrap();
    server.serve(service);

    let request = b"GET /v1/vms HTTP/1.1\r\n\r\n";
    let (mut reader, writer) = pipe().unwrap();
    let files = [writer.as_fd(); 3];
    assert_eq!(
        send_with_files(&client, request, &files).unwrap(),
        request.len()
    );
    // One of the three files still fits.
    let next = File::open("/dev/null").unwrap().as_raw_fd();
    let limit = getrlimit(Resource::Nofile);
    let exhausted = Rlimit {
        current: Some(u64::try_from(next).unwrap() + 1),
        ..limit
    };
    setrlimit(Resource::Nofile, exhausted).unwrap();
    server.serve(service);
    setrlimit(Resource::Nofile, limit).unwrap();

    // The server closes the connection after the response.
    let mut response = String::new();
    client.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 503 "), "{response}");
    let code = ErrorCode::HostExhausted.to_string();
    assert!(response.contains(&code), "{response}");
    assert!(response.contains("too many open files"), "{response}");

    // With enough descriptors, the server reads the request, which must not have files.
    send_with_files(&next_client, request, &files).unwrap();
    server.serve(service);
    let mut status = [0; 13];
    next_client.read_exact(&mut status).unwrap();
    assert_eq!(&status, b"HTTP/1.1 400 ");

    // The server has closed all files that it received: the pipe has no other writer.
    drop(writer);
    rustix::io::ioctl_fionbio(&reader, true).unwrap();
    assert_eq!(reader.read(&mut [0]).unwrap(), 0);
}
