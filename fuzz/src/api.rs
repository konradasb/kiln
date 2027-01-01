//! The API server.

mod valid_requests;

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use arbitrary::Arbitrary;
use kiln_api::{
    CONSOLE_PROTOCOL, DEBUGGER_PROTOCOL, Event, HostProcess, MIGRATION_PROTOCOL, SavingState,
    Server, SimulatedService, SnapshotFormats, VSOCK_PROTOCOL, Version, Vm, VmState,
};
use kiln_test_files::TestDirectory;

use kiln_unix_socket::{MAX_PASSED_FILES, send_with_files};
use valid_requests::{VALID_REQUESTS, ValidRequest};

/// The paths of all operations for the VM `a` and its device `b`, and some unusual paths.
static PATHS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let document = kiln_api::openapi_document();
    let paths = document["paths"].as_object().unwrap().keys();
    let paths = paths.map(|path| path.replace("{vm}", "a").replace("{id}", "b"));
    let unusual = ["/v1/vms/%61/stop", "/v1/vms?a=b", "/v1/vms//", "*"];
    let paths: Vec<_> = paths.chain(unusual.map(str::to_owned)).collect();
    assert!(paths.len() <= 256, "the index of a path is one byte");
    assert!(!paths.concat().contains('{'), "a path has an unknown part");
    paths
});

/// The maximum number of times that a client sends the same request in a row.
const MAX_REPETITIONS: usize = 8;

/// The maximum number of times that the server is run for one piece of input.
const MAX_TURNS: usize = 1000;

/// The behaviour of two clients.
#[derive(Arbitrary, Debug)]
struct Input<'data> {
    /// Whether the clients use the name of an existing VM, on which many paths depend.
    has_vm: bool,
    /// The messages of both clients, in order.
    messages: Vec<(Sender, Message<'data>)>,
}

/// The client that sends a message.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Sender {
    /// The first client.
    First,
    /// The second client.
    Second,
}

/// A protocol that replaces HTTP on a connection.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Upgrade {
    /// The protocol of the console.
    Console,
    /// The protocol of vsock.
    Vsock,
    /// The protocol of the debugger.
    Debugger,
    /// The protocol of migrations.
    Migration,
}

impl Upgrade {
    /// Returns the name for the header `Upgrade`.
    fn name(self) -> &'static str {
        match self {
            Self::Console => CONSOLE_PROTOCOL,
            Self::Vsock => VSOCK_PROTOCOL,
            Self::Debugger => DEBUGGER_PROTOCOL,
            Self::Migration => MIGRATION_PROTOCOL,
        }
    }
}

/// A message from a client.
#[derive(Arbitrary, Debug)]
enum Message<'data> {
    /// Arbitrary bytes.
    Any(&'data [u8]),
    /// A valid request from a list, with this change of the number of files.
    Valid(u8, i8),
    /// A valid or almost valid request.
    Request {
        /// The method, as an index into a list.
        method: u8,
        /// The path, as an index into a list.
        path: u8,
        /// Additional headers, or arbitrary bytes in their place.
        headers: &'data str,
        /// The value of `Content-Length`, if it is not the actual length.
        wrong_length: Option<u32>,
        /// Whether the client sends `Expect: 100-continue`.
        is_patient: bool,
        /// The protocol to which the client wants to switch, which ends HTTP on the connection.
        upgrade: Option<Upgrade>,
        /// The body.
        body: Body<'data>,
        /// The number of files sent with the request.
        file_count: u8,
        /// The number of bytes before a pause.
        cut: u16,
        /// How many times the client repeats the request without waiting for a response. The server
        /// answers only a few of them in a row.
        repetitions: u8,
    },
}

/// The body of a request.
#[derive(Arbitrary, Debug)]
enum Body<'data> {
    /// No body.
    Nothing,
    /// Arbitrary bytes.
    Any(&'data [u8]),
    /// A request to create a VM with this name and this kernel path.
    CreateVm(&'data str, &'data str),
    /// A request to create a VM from the snapshot at this path, with a new path for the disk with
    /// this ID.
    RestoreVm(&'data str, &'data str, &'data str),
    /// A request to write a snapshot to the files at these indices.
    CreateSnapshot(u8, u8),
    /// A request for forks with this name, with the files at these indices, and with a resource for
    /// the device with this ID.
    CreateForks(&'data str, &'data str, [u8; 3]),
}

impl Message<'_> {
    /// Returns the two pieces of the message.
    fn pieces(&self) -> (Vec<u8>, Vec<u8>) {
        const METHODS: [&str; 6] = ["GET", "POST", "PUT", "DELETE", "get", "PATCH"];
        let (mut first, cut) = match self {
            Self::Any(bytes) => return (bytes.to_vec(), Vec::new()),
            Self::Valid(number, _) => return (valid_request(*number).bytes(), Vec::new()),
            Self::Request {
                method,
                path,
                headers,
                wrong_length,
                is_patient,
                upgrade,
                body,
                file_count: _,
                cut,
                repetitions,
            } => {
                let body = body.content();
                let length =
                    wrong_length.map_or(body.len(), |length| usize::try_from(length).unwrap());
                let expectation = if *is_patient {
                    "Expect: 100-continue\r\n"
                } else {
                    ""
                };
                let upgrade = upgrade.map_or(String::new(), |upgrade| {
                    format!("Connection: Upgrade\r\nUpgrade: {}\r\n", upgrade.name())
                });
                let method = METHODS[usize::from(*method) % METHODS.len()];
                let path = &PATHS[usize::from(*path) % PATHS.len()];
                let head = format!(
                    "{method} {path} HTTP/1.1\r\nContent-Length: {length}\r\n{expectation}{upgrade}{headers}\r\n"
                );
                let count = 1 + usize::from(*repetitions) % MAX_REPETITIONS;
                let request = [head.into_bytes(), body].concat();
                (request.repeat(count), *cut)
            }
        };
        let second = first.split_off(first.len().min(cut.into()));
        (first, second)
    }

    /// Returns the number of files sent with the first piece.
    fn file_count(&self) -> usize {
        match self {
            Self::Any(_) => 0,
            Self::Valid(number, change) => {
                let count = valid_request(*number).file_count;
                count
                    .saturating_add_signed((*change).into())
                    .min(MAX_PASSED_FILES)
            }
            Self::Request { file_count, .. } => usize::from(*file_count) % (MAX_PASSED_FILES + 1),
        }
    }
}

/// Returns the request with this number in the list.
fn valid_request(number: u8) -> ValidRequest {
    VALID_REQUESTS[usize::from(number) % VALID_REQUESTS.len()]
}

impl ValidRequest {
    /// Returns the bytes of the request.
    fn bytes(self) -> Vec<u8> {
        let Self {
            method, path, body, ..
        } = self;
        let length = body.len();
        let request = format!("{method} {path} HTTP/1.1\r\nContent-Length: {length}\r\n\r\n{body}");
        request.into_bytes()
    }
}

impl Body<'_> {
    /// Returns the bytes of the body.
    fn content(&self) -> Vec<u8> {
        match self {
            Self::Nothing => Vec::new(),
            Self::Any(bytes) => bytes.to_vec(),
            Self::CreateVm(name, kernel) => {
                let boot = serde_json::json!({ "kernel": kernel });
                let spec = serde_json::json!({ "name": name, "boot": boot });
                serde_json::json!({ "spec": spec }).to_string().into_bytes()
            }
            Self::RestoreVm(path, id, disk) => {
                let mut disks = serde_json::Map::new();
                disks.insert((*id).to_owned(), serde_json::json!({ "path": disk }));
                let overrides = serde_json::json!({ "disks": disks });
                let request =
                    serde_json::json!({ "snapshot": { "path": path, "overrides": overrides } });
                request.to_string().into_bytes()
            }
            Self::CreateForks(name, id, files) => {
                let [listener, writable, readable] = files.map(|file| file % 9);
                let mut disks = serde_json::Map::new();
                let overlay = serde_json::json!({
                    "overlay": id,
                    "writable": { "fd": writable },
                    "readable": { "fd": readable },
                });
                disks.insert((*id).to_owned(), overlay);
                let child = serde_json::json!({
                    "name": name,
                    "listener": { "fd": listener },
                    "disks": disks,
                });
                serde_json::json!({ "children": [child] })
                    .to_string()
                    .into_bytes()
            }
            Self::CreateSnapshot(state, memory) => {
                let request = serde_json::json!({
                    "state": { "fd": state % 9 },
                    "memory": { "fd": memory % 9 },
                });
                request.to_string().into_bytes()
            }
        }
    }
}

/// Sends arbitrary bytes to the server in arbitrary pieces. The server responds with valid HTTP or
/// waits for more input. Other clients can still use the server and receive all events.
pub fn api(data: &[u8]) {
    let Some(input) = crate::input::<Input<'_>>(data) else {
        return;
    };
    let directory = TestDirectory::new("fuzz");
    let socket = directory.join("api");
    let (mut server, mut service) = server_at(&socket, input.has_vm);
    let [mut first, mut second] = [(); 2].map(|()| Client::connect(&socket));
    for (sender, message) in input.messages {
        let client = match sender {
            Sender::First => &mut first,
            Sender::Second => &mut second,
        };
        let (beginning, rest) = message.pieces();
        client.send_with_files(&beginning, message.file_count(), &mut server, &mut service);
        client.send(&rest, &mut server, &mut service);
    }
    for Client { answers, .. } in [first, second] {
        let is_http = answers.is_empty() || answers.starts_with(b"HTTP/1.1 ");
        assert!(is_http, "{}", String::from_utf8_lossy(&answers));
    }

    let mut other = Client::connect(&socket);
    let request = b"GET /v1/vms HTTP/1.1\r\n\r\n";
    other.send(request, &mut server, &mut service);
    assert!(other.answers.starts_with(b"HTTP/1.1 200 "));

    let mut follower = Client::connect(&socket);
    let request = b"GET /v1/vms/a/events HTTP/1.1\r\n\r\n";
    follower.send(request, &mut server, &mut service);
    expect_events(&follower.answers);
}

/// Creates a server, and a service with or without the VM `a`.
fn server_at(socket: &Path, has_vm: bool) -> (Server, SimulatedService) {
    let version = Version::new("1.2.3", &[], SnapshotFormats::default());
    let vm = has_vm.then(|| Vm {
        name: "a".to_owned(),
        state: VmState::Created,
        stop: None,
        panicked: false,
        memory: None,
        cpu: None,
        deadline: None,
        process: HostProcess { id: 1 },
        addresses: BTreeMap::new(),
        disks: BTreeMap::new(),
        lost_writes: BTreeMap::new(),
        spec: kiln_spec::VmSpec::default(),
    });
    let service = SimulatedService {
        vm,
        ..SimulatedService::default()
    };
    (Server::bind(socket, version).unwrap(), service)
}

/// Checks that a client received the events of a VM in order, or that the VM does not exist.
fn expect_events(answers: &[u8]) {
    let answers = str::from_utf8(answers).unwrap();
    if answers.starts_with("HTTP/1.1 404 ") {
        return;
    }
    let (head, events) = answers.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let mut last_id = 0;
    for event in events.split_terminator("\n\n") {
        let (id, document) = event.split_once('\n').unwrap();
        let document = document.strip_prefix("data: ").unwrap();
        let event: Event = serde_json::from_str(document).unwrap();
        assert_eq!(id, format!("id: {}", event.id));
        assert!(event.id > last_id, "{events}");
        last_id = event.id;
    }
}

/// A client that never blocks.
struct Client {
    /// The client's end of the connection.
    stream: UnixStream,
    /// All bytes received so far.
    answers: Vec<u8>,
}

impl Client {
    /// Connects to the server.
    fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).unwrap();
        stream.set_nonblocking(true).unwrap();
        Self {
            stream,
            answers: Vec::new(),
        }
    }

    /// Sends bytes with files, and runs the server until it is idle.
    fn send_with_files(
        &mut self,
        bytes: &[u8],
        file_count: usize,
        server: &mut Server,
        service: &mut SimulatedService,
    ) {
        let file = OpenOptions::new().write(true).open("/dev/null").unwrap();
        let files = [file.as_fd(); MAX_PASSED_FILES];
        let sent = send_with_files(&self.stream, bytes, &files[..file_count]).unwrap_or(0);
        self.send(&bytes[sent..], server, service);
    }

    /// Sends bytes, and runs the server until it is idle.
    fn send(&mut self, mut bytes: &[u8], server: &mut Server, service: &mut SimulatedService) {
        for _ in 0..MAX_TURNS {
            // The write fails once the server has closed the connection.
            let sent = self.stream.write(bytes).unwrap_or(0);
            bytes = &bytes[sent..];
            server.serve(service);
            if service.saving == SavingState::Writing {
                service.saving = SavingState::Done;
            }
            let before = self.answers.len();
            // The read ends with an error once no more data is available.
            let _ = self.stream.read_to_end(&mut self.answers);
            // The server has further requests of this client if it needs no event to continue.
            let is_idle = server.time_to_repetition() != Some(Duration::ZERO);
            if sent == 0 && self.answers.len() == before && !server.has_output() && is_idle {
                return;
            }
        }
        assert!(!server.has_output(), "the server does not become idle");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detects requests that the server refuses. Later requests use the devices of earlier ones.
    #[test]
    fn the_server_performs_the_valid_requests() {
        for has_vm in [true, false] {
            let directory = TestDirectory::new("fuzz");
            let socket = directory.join("api");
            let (mut server, mut service) = server_at(&socket, has_vm);
            let is_possible = |request: &ValidRequest| has_vm != (request.path == "/v1/vms");
            for request in VALID_REQUESTS.into_iter().filter(is_possible) {
                let mut client = Client::connect(&socket);
                let (bytes, count) = (request.bytes(), request.file_count);
                client.send_with_files(&bytes, count, &mut server, &mut service);
                let answer = String::from_utf8_lossy(&client.answers);
                assert!(answer.starts_with("HTTP/1.1 2"), "{request:?}: {answer}");
                if !has_vm {
                    service.vm = None;
                }
            }
        }
    }
}
