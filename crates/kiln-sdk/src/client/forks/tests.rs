//! Tests with Kiln's API server, and with a server that does not respond.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;
use std::{fs, io, thread};

use kiln_api::{CreateVm, NewChild, NewNetwork, SnapshotFormats, Version, VmOrigin};
use kiln_error_codes::ErrorCode;
use kiln_overlay::{Layers, Overlay, WhenNew};
use kiln_spec::{DiskSpec, NetworkSpec, VmSpec};
use kiln_test_files::TestDirectory;
use kiln_unix_socket::{MAX_PASSED_FILES, receive_with_files};
use serde::Serialize;

use super::*;
use crate::client::tests::{Served, request, socket};
use crate::{ChildNetwork, OverlayLocation};

/// A new directory, which is removed with its contents.
struct Directory(TestDirectory);

impl Directory {
    fn new() -> Self {
        Self(TestDirectory::new("sdk-fork"))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Returns the names of all files, in alphabetical order.
    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.0).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    /// Creates an overlay, and returns the request for a VM with this one, a temporary overlay, and
    /// a disk without any.
    fn request(&self) -> CreateVm {
        create_overlay(&self.path("o.2"));
        let mut request = request("/vmlinux").started();
        let VmOrigin::Spec(spec) = &mut request.origin else {
            unreachable!("it is a new VM");
        };
        let disk = || DiskSpec::new("/disk");
        spec.disks = vec![
            DiskSpec {
                overlay: Some(self.path("o.2")),
                ..disk()
            },
            DiskSpec {
                temporary_overlay: Some(self.0.to_path_buf()),
                ..disk()
            },
            disk(),
        ];
        spec.name_devices();
        request
    }

    /// Returns a child with both sockets in this directory.
    fn child(&self, name: &str) -> Child {
        Child {
            vsock_socket: Some(self.path(&format!("{name}.v"))),
            ..Child::new(name, self.path(&format!("{name}.s")))
        }
    }
}

/// Creates an overlay for a disk of one page, as the process of a VM does.
fn create_overlay(path: &Path) {
    let mut options = File::options();
    let file = options.read(true).write(true).create_new(true).open(path);
    let file = file.unwrap();
    Overlay::open(&file, 8, Layers::none(8), WhenNew::Create).unwrap();
}

#[test]
fn a_fork_creates_no_file_beside_one_that_is_no_overlay() {
    let server = Served::start();
    let directory = Directory::new();
    let mut vm = server.client.create(&directory.request()).unwrap();
    fs::write(directory.path("text"), "[Unit]\n".repeat(1000)).unwrap();
    let made = Command::new("mkfifo").arg(directory.path("pipe")).status();
    assert!(made.unwrap().success());
    let files = directory.names();
    for path in ["text", "pipe", "missing", "."].map(|name| directory.path(name)) {
        vm.spec.disks[0].overlay = Some(path.clone());
        let api = socket();
        let listener = UnixListener::bind(&api).unwrap();
        let vm = vm.clone();
        let answering = thread::spawn(move || serve_without_forks(&listener, [&vm]));
        let child = vec![directory.child("a")];
        let error = Client::new(&api).fork("web", child, &ForkOptions::default());
        let code = error.unwrap_err().code();
        assert_eq!(code, Some(ErrorCode::OverlayNotUsable), "{path:?}");
        answering.join().unwrap();
        fs::remove_file(api).unwrap();
        assert_eq!(directory.names(), files);
    }
}

#[test]
fn a_fork_creates_the_files_of_its_children() {
    let served = Served::start();
    let client = &served.client;
    let directory = Directory::new();
    client.create(&directory.request()).unwrap();
    fs::write(directory.path("o.1"), "of another VM").unwrap();
    let network = NewNetwork {
        device: File::open("/dev/null").unwrap().into(),
        other_queues: Vec::new(),
        mtu: 1500,
        tap: None,
        rules: None,
        address: None,
        ports: Vec::new(),
        vhost: Vec::new(),
    };
    let chosen = OverlayLocation::File(directory.path("chosen"));
    let children = vec![
        Child {
            networks: BTreeMap::from([("net0".to_owned(), ChildNetwork::Open(network))]),
            ..directory.child("a")
        },
        directory.child("b"),
        Child {
            disks: BTreeMap::from([("disk0".to_owned(), chosen)]),
            ..directory.child("c")
        },
    ];
    // The service refuses the second child.
    let forks = client
        .fork("web", children, &ForkOptions::default())
        .unwrap();
    assert_eq!(forks.vm.name, "web");
    let codes = forks.children.iter().map(|child| match child {
        Ok(child) => Ok(&*child.name),
        Err(error) => Err(error.code()),
    });
    let refused = Err(Some(ErrorCode::HostExhausted));
    assert_eq!(codes.collect::<Vec<_>>(), [Ok("a"), refused, Ok("c")]);
    // The parent keeps its old overlay, so the new one with the number 3 was removed. All files of
    // the second child were removed too.
    assert_eq!(
        directory.names(),
        ["a.s", "a.v", "c.s", "c.v", "chosen", "o.1", "o.2", "o.4"]
    );
    let mode = |name| fs::metadata(directory.path(name)).unwrap().permissions();
    assert_eq!(mode("o.4").mode() & 0o777, 0o600);
    assert_eq!(mode("a.s").mode() & 0o777, 0o600);
}

#[test]
fn a_failed_fork_leaves_no_files() {
    let served = Served::start();
    let client = &served.client;
    let directory = Directory::new();
    let fork = |child| client.fork("web", vec![child], &ForkOptions::default());
    let error = fork(directory.child("a")).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));

    client.create(&directory.request()).unwrap();
    let tap = Child {
        networks: BTreeMap::from([("net0".to_owned(), ChildNetwork::Tap("kiln-none".into()))]),
        ..directory.child("a")
    };
    let expected = if cfg!(target_os = "linux") {
        ErrorCode::NoTap
    } else {
        ErrorCode::TapNotAllowed
    };
    assert_eq!(fork(tap).unwrap_err().code(), Some(expected));

    let missing = OverlayLocation::Temporary(directory.path("missing"));
    let overlay = |id: &str| Child {
        disks: BTreeMap::from([(id.to_owned(), missing.clone())]),
        ..directory.child("a")
    };
    let error = fork(overlay("disk0")).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::OverlayNotUsable));
    // This disk has no overlay.
    let error = fork(overlay("disk2")).unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error}");

    let error = fork(Child::new("a", "/nowhere/a.s")).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::ApiSocketNotMade));
    assert_eq!(directory.names(), ["o.2"]);
}

/// Receives a request for each document. Responds to a `GET` request with the document, and closes
/// the connection of a fork without a response.
fn serve_without_forks<'document, Document: Serialize + 'document>(
    listener: &UnixListener,
    documents: impl IntoIterator<Item = &'document Document>,
) {
    for document in documents {
        let document = serde_json::to_string(document).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let mut bytes = [0; 4096];
        // This closes the received files.
        let count = receive_with_files(&stream, &mut bytes, &mut Vec::new()).unwrap();
        if bytes[..count].starts_with(b"GET ") {
            let length = document.len();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{document}"
            )
            .unwrap();
        }
    }
}

#[test]
fn a_fork_without_a_response_keeps_the_overlays_of_the_parent() {
    let served = Served::start();
    let directory = Directory::new();
    let before = served.client.create(&directory.request()).unwrap();
    // The first fork assigns the number 1 to the new overlay of the parent.
    let mut after = before.clone();
    after.spec.disks[0].overlay = Some(directory.path("o.1"));
    for (documents, kept) in [
        (vec![&before, &before, &after], vec!["o.1", "o.2"]),
        (vec![&before; 2], vec!["o.2"]),
    ] {
        let path = socket();
        let listener = UnixListener::bind(&path).unwrap();
        let documents: Vec<_> = documents.into_iter().cloned().collect();
        // The last request asks for the overlays of the parent. In the second round it gets no
        // response, and the overlay is empty.
        let answering = thread::spawn(move || serve_without_forks(&listener, &documents));
        let child = vec![directory.child("a")];
        let client = Client::new(&path);
        let error = client.fork("web", child, &ForkOptions::default());
        assert!(matches!(error, Err(Error::Interrupted(_))), "{error:?}");
        answering.join().unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(directory.names(), kept);
        let _ = fs::remove_file(directory.path("o.1"));
    }
}

/// The child does not exist after the fork, so another program can start a VM at its socket before
/// the cleanup.
#[test]
fn a_fork_without_a_response_leaves_the_new_vm_at_a_socket_alone() {
    let served = Served::start();
    let directory = Directory::new();
    let vm = served.client.create(&directory.request()).unwrap();
    let path = socket();
    let listener = UnixListener::bind(&path).unwrap();
    let sockets = ["a.s", "a.v"].map(|name| directory.path(name));
    let answering = thread::spawn(move || {
        serve_without_forks(&listener, [&vm]);
        let (stream, _) = listener.accept().unwrap();
        receive_with_files(&stream, &mut [0; 4096], &mut Vec::new()).unwrap();
        let replaced = sockets.map(|socket| {
            fs::remove_file(&socket).unwrap();
            UnixListener::bind(socket).unwrap()
        });
        drop(stream);
        serve_without_forks(&listener, [&vm]);
        replaced
    });
    let child = vec![directory.child("a")];
    let error = Client::new(&path).fork("web", child, &ForkOptions::default());
    assert!(matches!(error, Err(Error::Interrupted(_))), "{error:?}");
    for listener in answering.join().unwrap() {
        listener.set_nonblocking(true).unwrap();
        // A connection may exist, but it was closed without a request.
        if let Ok((mut stream, _)) = listener.accept() {
            stream.set_nonblocking(false).unwrap();
            assert_eq!(io::copy(&mut stream, &mut io::sink()).unwrap(), 0);
        }
    }
    fs::remove_file(path).unwrap();
    assert_eq!(directory.names(), ["a.s", "a.v", "o.2"]);
}

/// Another client has forked the parent between the lost response and the question for overlays.
#[test]
fn a_fork_without_a_response_keeps_the_layers_of_the_parent() {
    let served = Served::start();
    let directory = Directory::new();
    let mut vm = served.client.create(&directory.request()).unwrap();
    let disk = &mut vm.spec.disks[0];
    disk.layers.push(directory.path("o.1"));
    disk.overlay = Some(directory.path("o.2"));
    let path = socket();
    let listener = UnixListener::bind(&path).unwrap();
    let answering = thread::spawn(move || serve_without_forks(&listener, [&vm; 3]));
    let child = vec![directory.child("a")];
    let error = Client::new(&path).fork("web", child, &ForkOptions::default());
    assert!(matches!(error, Err(Error::Interrupted(_))), "{error:?}");
    answering.join().unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(directory.names(), ["o.1", "o.2"]);
}

#[test]
fn a_fork_by_a_busy_parent_keeps_the_empty_overlays() {
    let served = Served::start();
    let directory = Directory::new();
    let vm = served.client.create(&directory.request()).unwrap();
    let path = socket();
    let listener = UnixListener::bind(&path).unwrap();
    let (cancellation, trigger) = io::pipe().unwrap();
    let answering = thread::spawn(move || {
        serve_without_forks(&listener, [&vm]);
        // The parent accepts the request for the fork, which the client then cancels, and that for
        // its overlays, but responds to neither.
        let mut trigger = Some(trigger);
        let waiting = [(); 2].map(|()| {
            let (stream, _) = listener.accept().unwrap();
            // This closes the received files.
            receive_with_files(&stream, &mut [0; 4096], &mut Vec::new()).unwrap();
            trigger.take();
            stream
        });
        for mut stream in waiting {
            io::copy(&mut stream, &mut io::sink()).unwrap();
        }
    });
    let child = vec![directory.child("a")];
    let client = Client::new(&path).with_cancellation(cancellation);
    let error = client.fork("web", child, &ForkOptions::default());
    assert!(matches!(error, Err(Error::Cancelled)), "{error:?}");
    answering.join().unwrap();
    fs::remove_file(path).unwrap();
    // The parent may continue with this overlay.
    assert_eq!(directory.names(), ["o.1", "o.2"]);
}

#[test]
fn an_old_process_gets_no_files_of_vhost_net() {
    let card = |vhost| NetworkSpec {
        vhost,
        ..NetworkSpec::default()
    };
    for (api, accepts) in [("1.3", false), ("1.4", true)] {
        let path = socket();
        let listener = UnixListener::bind(&path).unwrap();
        let mut version = Version::new("1.0.1", &[], SnapshotFormats::default());
        api.clone_into(&mut version.api);
        // The server answers only one request, that for the version.
        let answering = thread::spawn(move || serve_without_forks(&listener, [&version]));
        let client = Client::new(&path);
        for (vhost, expected) in [(false, false), (true, accepts)] {
            let parent = VmSpec {
                networks: vec![card(vhost)],
                ..VmSpec::default()
            };
            let parent = without_unaccepted_vhost(&client, parent).unwrap();
            assert_eq!(parent.networks, [card(expected)], "{api}");
        }
        answering.join().unwrap();
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn a_fork_asks_for_the_version_if_a_card_has_vhost() {
    let served = Served::start();
    let directory = Directory::new();
    let mut vm = served.client.create(&directory.request()).unwrap();
    vm.spec.networks = vec![NetworkSpec {
        vhost: true,
        ..NetworkSpec::default()
    }];
    let path = socket();
    let listener = UnixListener::bind(&path).unwrap();
    let answering = thread::spawn(move || serve_without_forks(&listener, [&vm; 2]));
    let children = vec![directory.child("a")];
    let error = Client::new(&path).fork("web", children, &ForkOptions::default());
    // The answer to the second request is a VM instead of a version.
    assert!(matches!(error, Err(Error::InvalidResponse(_))), "{error:?}");
    answering.join().unwrap();
    fs::remove_file(path).unwrap();
}

/// Returns a child with only a socket.
fn new_child(name: &str) -> NewChild<OwnedFd> {
    let path = socket();
    let listener = UnixListener::bind(&path).unwrap();
    fs::remove_file(path).unwrap();
    NewChild {
        name: name.to_owned(),
        listener: listener.into(),
        stdin: None,
        stdout: None,
        keep: None,
        stderr: None,
        networks: BTreeMap::new(),
        vsock: None,
        disks: BTreeMap::new(),
        metadata: None,
    }
}

#[test]
fn a_vm_can_be_forked_with_opened_files() {
    let served = Served::start();
    let client = &served.client;
    let fork = |count| {
        let children = (0..count).map(|number| new_child(&number.to_string()));
        let request = CreateForks {
            children: children.collect(),
            disks: BTreeMap::new(),
            start: true,
        };
        client.fork_with_files("web", request)
    };
    assert_eq!(fork(1).unwrap_err().code(), Some(ErrorCode::VmNotFound));
    client.create(&request("/vmlinux").started()).unwrap();
    // The service refuses the second child.
    let forks = fork(3).unwrap();
    assert_eq!(forks.vm.name, "web");
    let names: Vec<_> = forks.children.iter().map(|child| &*child.name).collect();
    assert_eq!(names, ["0", "1", "2"]);
    let is_there = forks.children.iter().map(|child| child.process.is_some());
    assert_eq!(is_there.collect::<Vec<_>>(), [true, false, true]);
    let problem = forks.children[1].problem.as_ref().unwrap();
    assert_eq!(problem.code, ErrorCode::HostExhausted.to_string());
}

#[test]
fn a_request_with_too_many_files_is_not_sent() {
    let file = File::open("/dev/null").unwrap();
    let children = (0..=MAX_PASSED_FILES).map(|number| NewChild {
        listener: file.try_clone().unwrap().into(),
        ..new_child(&number.to_string())
    });
    let request = CreateForks {
        children: children.collect(),
        disks: BTreeMap::new(),
        start: false,
    };
    // No server listens there, and the request is not sent.
    let error = Client::new("/none")
        .fork_with_files("web", request)
        .unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
}
