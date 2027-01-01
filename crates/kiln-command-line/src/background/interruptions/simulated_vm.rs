//! A process of a VM that handles changes like a real one, except that it has no guest. It is a
//! thread of the test.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use kiln_api::{AddDisk, CreateForks, UpdateVm, UseMergedLayer, Vm, VmState};
use kiln_unix_socket::receive_with_files;
use serde_json::{Value, json};

/// The size of the header of an overlay.
const HEADER: usize = 4096;

/// Writes the header of an overlay with an ID on top of the content with another ID. ID 0 is the
/// base of the disk.
pub(in crate::background) fn write_header(path: &Path, id: u8, below: u8, is_frozen: bool) {
    let mut header = [
        &b"KILN-OVL"[..],
        &2_u32.to_le_bytes(),
        &u32::from(is_frozen).to_le_bytes(),
        &(3_u64 << 11).to_le_bytes(),
        &[id; 16],
        &[below; 16],
        &(3_u64 << 20).to_le_bytes(),
        &5_u64.to_le_bytes(),
    ]
    .concat();
    header.resize(HEADER, 0);
    let mut options = OpenOptions::new();
    let file = options.write(true).create(true).truncate(false);
    let file = file.open(path).unwrap();
    file.write_all_at(&header, 0).unwrap();
}

/// Returns the ID in the header of an overlay.
fn id_of(path: &Path) -> u8 {
    fs::read(path).unwrap()[24]
}

/// A running process, or several with the children of the first one.
#[derive(Clone, Default)]
pub(super) struct Processes(Arc<Mutex<Vec<Process>>>);

/// One process.
struct Process {
    /// The path of its socket.
    socket: PathBuf,
    /// The VM.
    vm: Arc<Mutex<Vm>>,
    /// The thread.
    thread: JoinHandle<()>,
}

/// The state of a process.
struct State {
    /// The VM, which a test can change.
    vm: Arc<Mutex<Vm>>,
    /// The runtime directory.
    parent: PathBuf,
    /// The files that only keep their locks.
    _files: Vec<OwnedFd>,
    /// All processes.
    processes: Processes,
}

impl Processes {
    /// Starts the process of a VM in the runtime directory `parent`, and keeps its files open.
    pub(super) fn start(&self, parent: &Path, listener: UnixListener, vm: Vm, files: Vec<OwnedFd>) {
        listener.set_nonblocking(false).unwrap();
        let socket = parent.join(&vm.name).join("api.sock");
        let vm = Arc::new(Mutex::new(vm));
        let state = State {
            vm: Arc::clone(&vm),
            parent: parent.to_owned(),
            _files: files,
            processes: self.clone(),
        };
        let thread = thread::spawn(move || {
            for connection in listener.incoming() {
                if state.answer(connection.unwrap()).is_none() {
                    return;
                }
            }
        });
        self.0.lock().unwrap().push(Process { socket, vm, thread });
    }

    /// Changes the VM of the first process.
    pub(super) fn change(&self, change: impl FnOnce(&mut Vm)) {
        change(&mut self.0.lock().unwrap()[0].vm.lock().unwrap());
    }

    /// Ends all processes, and waits until they have released their files.
    pub(super) fn end(&self) {
        loop {
            let Some(process) = self.0.lock().unwrap().pop() else {
                return;
            };
            // A connection without a request ends a process, unless a test has removed the VM.
            if !process.thread.is_finished() {
                let _ = UnixStream::connect(&process.socket);
            }
            process.thread.join().unwrap();
        }
    }
}

impl State {
    /// Answers one request. Returns `None` for the end of the process.
    fn answer(&self, mut connection: UnixStream) -> Option<()> {
        let mut files = Vec::new();
        let (head, body) = receive(&connection, &mut files)?;
        let shared = Arc::clone(&self.vm);
        let vm = &mut *shared.lock().unwrap();
        let document = match head.split(' ').collect::<Vec<_>>()[..2] {
            ["GET", _] => json!(vm),
            ["PUT", path] if path.ends_with("/merged-layer") => {
                let request: UseMergedLayer = serde_json::from_slice(&body).unwrap();
                let layers = &mut vm.spec.disks[0].layers;
                // Further layers are former temporary overlays, without a path.
                layers.splice(..request.count.min(layers.len()), [request.path]);
                json!(vm)
            }
            ["PUT", path] => {
                let request: AddDisk = serde_json::from_slice(&body).unwrap();
                assert!(path.ends_with(request.disk.id.as_deref().unwrap()));
                vm.spec.disks.push(request.disk);
                json!(vm)
            }
            ["PATCH", _] => {
                let request: UpdateVm = serde_json::from_slice(&body).unwrap();
                let card = &request.networks["net0"];
                vm.spec.networks[0].reach.clone_from(&card.reach);
                json!(vm)
            }
            ["POST", path] if path.ends_with("/resume") => {
                vm.state = VmState::Running;
                json!(vm)
            }
            ["POST", _] => self.fork(vm, &body, files),
            ["DELETE", _] => Value::Null,
            _ => panic!("{head}"),
        };
        let text = document.to_string();
        let length = text.len();
        // The client can have been killed.
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
        let _ = connection.write_all((head + &text).as_bytes());
        let _ = connection.read_to_end(&mut Vec::new());
        (!document.is_null()).then_some(())
    }

    /// Forks the VM: freezes the overlay, and starts the children.
    fn fork(&self, vm: &mut Vm, request: &[u8], files: Vec<OwnedFd>) -> Value {
        let request: CreateForks = serde_json::from_slice(request).unwrap();
        let mut files: Vec<_> = files.into_iter().map(Some).collect();
        let disk = &mut vm.spec.disks[0];
        let new = request.disks["disk0"].overlay.clone().unwrap();
        let old = disk.overlay.replace(new.clone()).unwrap();
        let below = id_of(&old);
        write_header(&new, below + 1, below, false);
        write_header(&old, below, below - 1, true);
        disk.layers.push(old);
        let mut children = Vec::new();
        for (id, child) in (100..).zip(request.children) {
            let mut new = vm.clone();
            new.name.clone_from(&child.name);
            new.process.id = u32::from(id);
            let overlay = child.disks["disk0"].overlay.clone().unwrap();
            write_header(&overlay, id, below, false);
            new.spec.disks[0].overlay = Some(overlay);
            let listener = files[child.listener.fd].take().unwrap().into();
            let lock = files[child.stdin.unwrap().fd].take().unwrap();
            self.processes
                .start(&self.parent, listener, new, vec![lock]);
            children.push(json!({ "name": child.name, "process": { "id": id } }));
        }
        json!({ "vm": vm, "children": children })
    }
}

/// Receives the head and the body of a request. Returns `None` at the end of the connection.
fn receive(connection: &UnixStream, files: &mut Vec<OwnedFd>) -> Option<(String, Vec<u8>)> {
    let mut received = Vec::new();
    loop {
        let mut part = [0; 4096];
        let count = receive_with_files(connection, &mut part, files).ok()?;
        if count == 0 {
            return None;
        }
        received.extend_from_slice(&part[..count]);
        let text = String::from_utf8_lossy(&received);
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head.lines().find_map(|line| {
            let (name, value) = line.split_once(": ")?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.parse().unwrap())
        });
        if body.len() >= length.unwrap_or(0) {
            return Some((head.to_owned(), body.as_bytes().to_vec()));
        }
    }
}
