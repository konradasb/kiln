//! Passed files at the descriptor limit of the process. This is a separate test program, because
//! the limit applies to the whole process.
#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixStream;

use kiln_unix_socket::{receive_with_available_files, receive_with_files, send_with_files};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

#[test]
fn the_bytes_arrive_without_the_files() {
    let (sender, mut receiver) = UnixStream::pair().unwrap();
    let file = File::open("/dev/null").unwrap();
    for bytes in [b"one", b"two"] {
        send_with_files(&sender, bytes, &[file.as_fd()]).unwrap();
    }
    send_with_files(&sender, b"end", &[]).unwrap();
    let next = File::open("/dev/null").unwrap().as_raw_fd();
    let limit = Rlimit {
        current: Some(u64::try_from(next).unwrap()),
        ..getrlimit(Resource::Nofile)
    };
    setrlimit(Resource::Nofile, limit).unwrap();
    let mut bytes = [0; 3];
    let mut files = Vec::new();
    let size = receive_with_available_files(&receiver, &mut bytes, &mut files);
    assert_eq!((size.unwrap(), &bytes, files.len()), (3, b"one", 0));
    receive_with_files(&receiver, &mut bytes, &mut files).unwrap_err();
    // The stream remains usable.
    receiver.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"end");
}
