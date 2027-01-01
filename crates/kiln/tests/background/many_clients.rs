//! A test of a running VM whose API has more clients than it serves at once.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use kiln_lab_files::wait_until;

use crate::user::{COUNT, User};

/// The number of clients that send only a part of a request. The server has 64 connections.
const SILENT: usize = 80;

/// The number of clients that send requests as fast as possible.
const FAST: usize = 4;

/// The maximum duration of a command. The server waits 2 s for a silent client, and some of the
/// clients only get a connection after others have lost theirs.
const LIMIT: Duration = Duration::from_secs(10);

/// Sends requests over new connections until the test ends, or the VM does.
fn send_requests(socket: &Path, is_over: &AtomicBool) {
    while !is_over.load(Ordering::Relaxed) {
        let Ok(mut client) = UnixStream::connect(socket) else {
            return;
        };
        let request = b"GET /v1/vms HTTP/1.1\r\nConnection: close\r\n\r\n";
        // The server closes the connections when the VM ends.
        let _ = client.write_all(request);
        let _ = client.read_to_end(&mut Vec::new());
    }
}

#[test]
#[ignore = "needs a lab host"]
fn many_clients_delay_neither_commands_nor_the_guest() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 3\r\n");
    let socket = user.directory.join("kiln/web/api.sock");
    let is_over = AtomicBool::new(false);
    thread::scope(|scope| {
        let silent: Vec<_> = (0..SILENT)
            .map(|_| {
                let mut client = UnixStream::connect(&socket).unwrap();
                client.write_all(b"GET /v1/vms HTTP/1.1\r\n").unwrap();
                client
            })
            .collect();
        for _ in 0..FAST {
            scope.spawn(|| send_requests(&socket, &is_over));
        }
        let begin = Instant::now();
        assert_eq!(user.inspect("web")["state"], "running");
        assert!(begin.elapsed() < LIMIT, "{:?}", begin.elapsed());
        let output = || user.kiln(&["logs", "web"]);
        let before = output();
        wait_until("more output", || output() != before);

        let begin = Instant::now();
        user.kiln(&["stop", "--force", "web"]);
        assert!(begin.elapsed() < LIMIT, "{:?}", begin.elapsed());
        is_over.store(true, Ordering::Relaxed);
        drop(silent);
    });
}
