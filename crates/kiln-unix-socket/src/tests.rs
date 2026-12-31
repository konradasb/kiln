//! Tests with real sockets.

use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::sync::Barrier;
use std::{env, thread};

use super::*;

/// Returns a unique path.
fn path(name: &str) -> PathBuf {
    env::temp_dir().join(format!("kiln-unix-socket-{name}-{}", process::id()))
}

#[test]
fn the_path_goes_away_with_its_owner() {
    let path = path("owned");
    let (_socket, owner) = listen(&path).unwrap();
    let mode = fs::metadata(&path).unwrap().mode();
    assert_eq!(mode & 0o777, 0o600);
    let unfinished = path.with_added_extension(process::id().to_string());
    assert!(!unfinished.exists());
    UnixStream::connect(&path).unwrap();
    let error = listen(&path).unwrap_err();
    assert!(matches!(error, ListenError::InUse { .. }), "{error}");
    drop(owner);
    assert!(!path.exists());
}

#[test]
#[cfg(target_os = "linux")]
fn a_socket_for_packets_is_replaced_only_after_its_process() {
    let path = path("packets");
    let (socket, owner) = listen_for_packets(&path).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    let error = listen_for_packets(&path).unwrap_err();
    assert!(matches!(error, ListenError::InUse { .. }), "{error}");
    owner.keep();
    drop(socket);
    drop(listen_for_packets(&path).unwrap());
    assert!(!path.exists());
}

/// The explanations of `KILN-E0106` and `KILN-E0407` contain this length.
#[test]
fn a_path_can_have_the_documented_length() {
    let max_length = if cfg!(target_os = "macos") { 98 } else { 100 };
    let mut path = path("long-").into_os_string();
    let missing = max_length - path.len();
    path.push("x".repeat(missing));
    drop(listen(Path::new(&path)).unwrap());
}

#[test]
fn only_an_abandoned_socket_is_replaced() {
    let path = path("abandoned");
    drop(UnixListener::bind(&path).unwrap());
    drop(listen(&path).unwrap());
    fs::write(&path, "a file").unwrap();
    let error = listen(&path).unwrap_err();
    assert!(matches!(error, ListenError::Refused { .. }), "{error}");
    assert_eq!(fs::read(&path).unwrap(), b"a file");
    fs::remove_file(&path).unwrap();
}

#[test]
fn a_socket_that_is_closed_soon_is_replaced() {
    let path = path("closing");
    let previous = UnixListener::bind(&path).unwrap();
    let end = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        drop(previous);
    });
    drop(listen(&path).unwrap());
    end.join().unwrap();
}

#[test]
fn a_socket_that_was_replaced_is_not_removed() {
    let path = path("replaced");
    let (_socket, owner) = listen(&path).unwrap();
    // Simulates a process that has found the abandoned socket before its replacement.
    let error = remove_if_still_abandoned(&path).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AddrInUse);
    UnixStream::connect(&path).unwrap();
    drop(owner);
    remove_if_still_abandoned(&path).unwrap();
}

#[test]
fn an_abandoned_socket_has_one_successor() {
    let path = path("successors");
    for _ in 0..200 {
        drop(UnixListener::bind(&path).unwrap());
        let start = Barrier::new(2);
        let attempt = || {
            start.wait();
            remove_abandoned(&path)
        };
        thread::scope(|scope| {
            let attempts = [scope.spawn(attempt), scope.spawn(attempt)];
            for attempt in attempts {
                attempt.join().unwrap().unwrap();
            }
        });
        assert!(!path.exists());
    }
}

#[test]
fn a_process_that_accepts_nothing_keeps_its_socket() {
    let path = path("silent");
    let (socket, _owner) = listen(&path).unwrap();
    rustix::net::listen(&socket, 0).unwrap();
    let mut clients = Vec::new();
    let error = loop {
        match connect_now(&path) {
            Ok(client) => clients.push(client),
            Err(error) => break error,
        }
        assert!(clients.len() < 200, "the accept queue has no limit");
    };
    assert_eq!(error.kind(), ErrorKind::WouldBlock, "{error}");
    let error = listen(&path).unwrap_err();
    assert!(matches!(error, ListenError::InUse { .. }), "{error}");
}

#[test]
fn an_unfinished_socket_of_a_killed_process_with_the_same_id_is_no_obstacle() {
    let path = path("same-id");
    let unfinished = path.with_added_extension(process::id().to_string());
    // The file of a socket remains after the end of its process.
    drop(UnixListener::bind(&unfinished).unwrap());
    let listening = listen(&path);
    fs::remove_file(&unfinished).unwrap();
    let (_socket, _path) = listening.unwrap();
    UnixStream::connect(&path).unwrap();
}
