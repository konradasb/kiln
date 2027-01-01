//! A test of a server that cannot open further files. It changes the limit of its process, so it
//! must be the only test in this file.
#![cfg(target_os = "linux")]

use std::fs::File;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;
use std::{env, process, thread};

use kiln_content_server::disk::{DiskSource, Image, ImageSettings, Server};
use kiln_content_server::{Cancellation, Listener, SourceError};
use kiln_unix_socket::{receive_with_files, send_with_files};
use log::{LevelFilter, Log, Metadata, Record};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, connect, socket};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// An image without content.
struct Empty;

impl DiskSource for Empty {
    fn fetch(&self, _: u64, _: &Cancellation) -> Result<Vec<u8>, SourceError> {
        Err("there is no content".into())
    }
}

/// A log that only counts the messages.
struct Counter(AtomicUsize);

/// The log of this process.
static COUNTER: Counter = Counter(AtomicUsize::new(0));

impl Log for Counter {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, _: &Record<'_>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    fn flush(&self) {}
}

#[test]
fn a_server_survives_a_lack_of_open_files() {
    log::set_logger(&COUNTER).unwrap();
    log::set_max_level(LevelFilter::Error);
    let path = env::temp_dir().join(format!("kiln-open-files-{}", process::id()));
    let listener = Listener::new(&path).unwrap();
    let stop = Cancellation::new().unwrap();
    let cache = File::from(memfd_create("cache", MemfdFlags::CLOEXEC).unwrap());
    let image = Image::new(cache, ImageSettings::new(4096, 4096), Arc::new(Empty)).unwrap();
    let server = Server::new(|_: &str, _: &Cancellation| Ok(image.clone()));
    // The kernel accepts a connection before the server does.
    let [first, vm] =
        [(); 2].map(|()| socket(AddressFamily::UNIX, SocketType::SEQPACKET, None).unwrap());
    let address = SocketAddrUnix::new(&path).unwrap();
    let hello = br#"{"hello":{"versions":[1],"image":"debian"}}"#;
    let receive = |vm: &OwnedFd| {
        let mut packet = [0; 1000];
        let size = receive_with_files(vm, &mut packet, &mut Vec::new());
        size.map(|size| packet[..size].to_vec())
    };
    let limit = getrlimit(Resource::Nofile);
    let (sender, answer) = channel();
    // The results are checked after the end of the server, because a panic would wait for it.
    let (early, late, result) = thread::scope(|scope| {
        let serving = scope.spawn(|| server.serve(listener, &stop));
        // The server has created its own files once it answers another VM.
        connect(&first, &address).unwrap();
        send_with_files(&first, hello, &[]).unwrap();
        receive(&first).unwrap();
        // The standard streams are open, so no further descriptor is available.
        let exhausted = Rlimit {
            current: Some(3),
            ..limit
        };
        setrlimit(Resource::Nofile, exhausted).unwrap();
        connect(&vm, &address).unwrap();
        send_with_files(&vm, hello, &[]).unwrap();
        scope.spawn(|| sender.send(receive(&vm)));
        // The server tries to accept the connection every 100 ms.
        let early = answer.recv_timeout(Duration::from_millis(500));
        setrlimit(Resource::Nofile, limit).unwrap();
        let late = answer.recv_timeout(Duration::from_secs(20));
        stop.cancel();
        (early, late, serving.join().unwrap())
    });
    assert!(early.is_err(), "{early:?}");
    assert!(late.unwrap().unwrap().starts_with(br#"{"welcome""#));
    result.unwrap();
    // The first failure has a message of its own, and the others share one.
    assert_eq!(COUNTER.0.load(Ordering::Relaxed), 2);
}
