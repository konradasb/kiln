//! The replacement of an abandoned socket at the descriptor limit of the process. This is a
//! separate test program, because the limit applies to the whole process.

use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixListener;

use kiln_unix_socket::{ListenError, UnboundSocket};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

#[test]
fn an_abandoned_socket_is_not_reported_as_in_use() {
    let path = std::env::temp_dir().join(format!("kiln-no-descriptor-{}", std::process::id()));
    drop(UnixListener::bind(&path).unwrap());
    let socket = UnboundSocket::new().unwrap();
    let next = File::open("/dev/null").unwrap().as_raw_fd();
    let limit = getrlimit(Resource::Nofile);
    let reached = Rlimit {
        current: Some(u64::try_from(next).unwrap()),
        ..limit
    };
    setrlimit(Resource::Nofile, reached).unwrap();
    let error = socket.listen(&path).unwrap_err();
    setrlimit(Resource::Nofile, limit).unwrap();
    let ListenError::Refused { source, .. } = error else {
        panic!("{error}");
    };
    let expected = rustix::io::Errno::MFILE.raw_os_error();
    assert_eq!(source.raw_os_error(), Some(expected));
    fs::remove_file(&path).unwrap();
}
