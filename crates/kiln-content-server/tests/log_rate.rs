//! A test of the log of a server. The log belongs to the whole process, so this must be the only
//! test in this file.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::sync::Mutex;
use std::{env, process, thread};

use kiln_content_server::disk::{Image, Server};
use kiln_content_server::{Cancellation, Listener};
use kiln_unix_socket::{receive_with_files, send_with_files};
use log::{LevelFilter, Log, Metadata, Record};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, connect, socket};

/// The number of connections with an invalid message.
const CONNECTIONS: usize = 20;

/// A log in memory.
struct Recorder(Mutex<Vec<String>>);

/// The log of this process.
static RECORDER: Recorder = Recorder(Mutex::new(Vec::new()));

impl Log for Recorder {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &Record<'_>) {
        self.0.lock().unwrap().push(record.args().to_string());
    }

    fn flush(&self) {}
}

#[test]
fn failed_connections_in_a_loop_share_a_message() {
    log::set_logger(&RECORDER).unwrap();
    log::set_max_level(LevelFilter::Error);
    let path = env::temp_dir().join(format!("kiln-log-rate-{}", process::id()));
    let listener = Listener::new(&path).unwrap();
    let stop = Cancellation::new().unwrap();
    let server = Server::new(|_: &str, _: &Cancellation| -> Result<Image, _> {
        unreachable!("no client requests an image")
    });
    let address = SocketAddrUnix::new(&path).unwrap();
    // The results are checked after the end of the server, because a panic would wait for it.
    let (conversations, result) = thread::scope(|scope| {
        let serving = scope.spawn(|| server.serve(listener, &stop));
        let converse = || {
            let vm = socket(AddressFamily::UNIX, SocketType::SEQPACKET, None)?;
            connect(&vm, &address)?;
            send_with_files(&vm, b"{}", &[])?;
            // The server closes the connection after its answer.
            while receive_with_files(&vm, &mut [0; 1000], &mut Vec::new())? > 0 {}
            std::io::Result::Ok(())
        };
        let conversations: Vec<_> = (0..CONNECTIONS).map(|_| converse()).collect();
        stop.cancel();
        (conversations, serving.join().unwrap())
    });
    result.unwrap();
    for conversation in conversations {
        conversation.unwrap();
    }
    let messages = RECORDER.0.lock().unwrap();
    let [first, others] = messages.as_slice() else {
        unreachable!("{messages:?}");
    };
    assert!(
        first.starts_with("cannot provide the disk of a VM: "),
        "{first}"
    );
    assert!(!first.contains("omitted"), "{first}");
    let omitted = format!("{first} ({} similar messages omitted)", CONNECTIONS - 1);
    assert_eq!(*others, omitted);
}
