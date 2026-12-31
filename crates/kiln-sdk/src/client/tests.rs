//! Tests with Kiln's API server and simulated VMs.

mod devices;
mod events;
mod hostile_process;
mod migration;
#[cfg(feature = "tls")]
mod remote;
mod snapshots;
#[cfg(feature = "tls")]
mod token;

use std::collections::BTreeMap;
use std::io::{self, Read, Write as _};
use std::net::Shutdown;
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Instant;
use std::{env, fs, iter, process};

use kiln_api::{
    AddHostDevice, AddNetwork, Change, DiskUpdate, Event, Feature, LayerCounts, MemoryUpdate,
    Problem, SavingState, Server, SimulatedService, SnapshotFormats, VmOrigin, VmState,
};
use kiln_error_codes::ErrorCode;
use kiln_spec::{
    BalloonOverrides, BalloonSpec, BootSpec, DiskServerSpec, DiskSpec, HostDeviceSpec,
    NetworkBackend, NetworkSpec, PmemSpec, ShareSpec, VmSpec,
};
use kiln_test_files::unused_path;
use kiln_units::ByteSize;
use kiln_unix_socket::connect_now;
use rustix::fs::{OFlags, fcntl_getfl};

use super::*;
use crate::device_files::{open_disk, open_pmem, open_share};
use crate::{AgentError, Refusal, SnapshotOptions, VsockError};

/// The time limit for a connection to a program in the guest.
const LONG: Duration = Duration::from_secs(5);

/// Returns a unique socket path.
pub(super) fn socket() -> PathBuf {
    unused_path("sdk")
}

/// Returns the version document of the test servers.
fn version() -> Version {
    Version::new("1.2.3", &[Feature::Pause], SnapshotFormats::default())
}

/// Kiln's API server in a thread, and a client for it.
pub(super) struct Served {
    pub(super) client: Client,
    /// Whether a snapshot is in progress.
    is_saving: Arc<AtomicBool>,
    is_over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Served {
    pub(super) fn start() -> Self {
        Self::with_snapshots(SavingState::Done)
    }

    /// Starts a server on which every snapshot reaches this state.
    fn with_snapshots(outcome: SavingState) -> Self {
        Self::with(SimulatedService::default(), outcome)
    }

    /// Starts a server with this service, on which every snapshot reaches this state. The handover
    /// of a migration takes some time.
    fn with(mut service: SimulatedService, outcome: SavingState) -> Self {
        let socket = socket();
        let mut server = Server::bind(&socket, version()).unwrap();
        let is_over = Arc::new(AtomicBool::new(false));
        let is_over_there = Arc::clone(&is_over);
        let is_saving = Arc::new(AtomicBool::new(false));
        let is_saving_there = Arc::clone(&is_saving);
        let thread = thread::spawn(move || {
            let mut handover_steps = 0;
            while !is_over_there.load(Ordering::Relaxed) {
                server.serve(&mut service);
                if service.saving == SavingState::Writing {
                    service.saving = outcome;
                }
                if service.saving == SavingState::Released {
                    thread::sleep(Duration::from_millis(1));
                    handover_steps += 1;
                    if handover_steps == 100 {
                        service.saving = SavingState::Done;
                    }
                }
                let is_saving =
                    matches!(service.saving, SavingState::Writing | SavingState::Released);
                is_saving_there.store(is_saving, Ordering::Relaxed);
                thread::sleep(Duration::from_micros(100));
            }
        });
        Self {
            client: Client::new(socket).with_timeout(Duration::from_secs(5)),
            is_saving,
            is_over,
            thread: Some(thread),
        }
    }

    /// Waits until a snapshot is in progress, or until none is.
    fn wait_for_snapshot(&self, is_saving: bool) {
        let deadline = Instant::now() + LONG;
        while self.is_saving.load(Ordering::Relaxed) != is_saving {
            assert!(Instant::now() < deadline, "is_saving is not {is_saving}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Cancels a snapshot of the VM `web` by `client`, and checks that no files remain.
    fn cancel_snapshot(&self, client: &Client) {
        let (cancellation, trigger) = io::pipe().unwrap();
        let client = client.clone().with_cancellation(cancellation);
        let directory = socket().with_extension("cancelled");
        let options = SnapshotOptions::default();
        thread::scope(|scope| {
            let saving = scope.spawn(|| client.create_snapshot("web", &directory, &options));
            self.wait_for_snapshot(true);
            drop(trigger);
            let saved = saving.join().unwrap();
            assert!(matches!(saved, Err(Error::Cancelled)), "{saved:?}");
        });
        assert!(!directory.exists());
        self.wait_for_snapshot(false);
        // The cancellation also applies to later requests, but not to those of other clients.
        let later = client.version();
        assert!(matches!(later, Err(Error::Cancelled)), "{later:?}");
        self.client.vm("web").unwrap();
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

pub(super) fn request(kernel: &str) -> CreateVm {
    let spec = VmSpec {
        name: Some("web".to_owned()),
        boot: BootSpec {
            kernel: Some(kernel.into()),
            ..BootSpec::default()
        },
        ..VmSpec::default()
    };
    CreateVm::new(spec)
}

#[test]
fn requests_change_the_vm_state() {
    let served = Served::start();
    let client = &served.client;
    assert_eq!(client.version().unwrap(), version());
    assert_eq!(client.vms().unwrap(), []);
    let vm = client.create(&request("/vmlinux")).unwrap();
    assert_eq!((&*vm.name, vm.state), ("web", VmState::Created));
    assert_eq!(
        VmOrigin::Spec(Box::new(vm.spec.clone())),
        request("/vmlinux").origin
    );
    assert_eq!(client.vm("web").unwrap(), vm);
    assert_eq!(client.vms().unwrap(), [vm]);
    assert_eq!(client.start("web").unwrap().state, VmState::Running);
    assert_eq!(client.pause("web").unwrap().state, VmState::Paused);
    assert_eq!(client.resume("web").unwrap().state, VmState::Running);
    assert_eq!(client.shut_down("web").unwrap().state, VmState::Stopped);
    assert_eq!(client.start("web").unwrap().state, VmState::Running);
    assert_eq!(client.stop("web").unwrap().state, VmState::Stopped);
    client.delete("web").unwrap();
    assert_eq!(client.vms().unwrap(), []);
}

/// Returns the request of a client with this trace context.
fn request_in_trace(context: &str) -> String {
    let socket = socket();
    let listener = UnixListener::bind(&socket).unwrap();
    let thread = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = vec![0; 4096];
        let count = stream.read(&mut request).unwrap();
        request.truncate(count);
        String::from_utf8(request).unwrap()
    });
    let client = Client::new(&socket).with_trace_context(context);
    // The server closes the connection without a response.
    client.version().unwrap_err();
    fs::remove_file(socket).unwrap();
    thread.join().unwrap()
}

#[test]
fn requests_belong_to_a_trace() {
    let span = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    let request = request_in_trace(span);
    let header = format!("\r\ntraceparent: {span}\r\n");
    assert!(request.contains(&header), "{request}");
    let request = request_in_trace(&format!("{span}\r\nX: y"));
    assert!(!request.contains("traceparent"), "{request}");
}

#[test]
fn a_running_vm_can_be_resized() {
    let served = Served::start();
    let client = &served.client;
    let mut request = request("/vmlinux").started();
    let VmOrigin::Spec(spec) = &mut request.origin else {
        unreachable!("it is a new VM");
    };
    spec.balloon = Some(BalloonSpec::default());
    client.create(&request).unwrap();
    let size = ByteSize::from_mib(64);
    let update = UpdateVm {
        balloon: Some(BalloonOverrides { size: Some(size) }),
        memory: Some(MemoryUpdate { size: Some(size) }),
        disks: BTreeMap::from([(
            "disk0".to_owned(),
            DiskUpdate {
                size: Some(size),
                ..DiskUpdate::default()
            },
        )]),
        ..UpdateVm::default()
    };
    let vm = client.update("web", &update).unwrap();
    assert_eq!(vm.spec.balloon.unwrap().size, size);
    assert_eq!(vm.spec.memory.size, size);
    assert_eq!(vm.disks["disk0"].size, size);
    let balloon = client.balloon("web").unwrap();
    assert_eq!((balloon.size, balloon.actual_size), (size, size));
    assert_eq!(balloon.guest.unwrap().total, Some(vm.spec.memory.size));
    let reclaimed = client.reclaim_memory("web").unwrap();
    assert_eq!(reclaimed, ByteSize::from_mib(16));
    assert_eq!(client.metrics().unwrap(), "vms 1\n");
    let error = client.balloon("other").unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
}

#[test]
fn a_problem_has_a_code_and_a_pointer() {
    let served = Served::start();
    let error = served.client.create(&request("vmlinux")).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::InvalidValue));
    let Error::Problem(problem) = error else {
        unreachable!("it has a code");
    };
    assert_eq!(problem.pointer.as_deref(), Some("/spec/boot/kernel"));
    // A name with special characters remains a single path segment.
    for name in [
        "other",
        "web/start",
        "a?b",
        "a b",
        "a HTTP/1.1\r\n\r\n",
        "ė",
        "..",
    ] {
        let error = served.client.vm(name).unwrap_err();
        assert_eq!(error.code(), Some(ErrorCode::VmNotFound), "{name}: {error}");
    }
}

#[test]
fn the_reason_for_the_refusal_of_a_large_request_is_reported() {
    let served = Served::start();
    let error = served.client.create(&request(&"a".repeat(2 << 20)));
    let error = error.unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::RequestTooLarge), "{error}");
}

/// Returns the error of a client that receives `answer`.
fn error_for(answer: &'static [u8]) -> Error {
    let socket = socket();
    let listener = UnixListener::bind(&socket).unwrap();
    let thread = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut bytes = [0; 1024];
        assert_ne!(stream.read(&mut bytes).unwrap(), 0);
        stream.write_all(answer).unwrap();
        // Waits until the client closes the connection.
        if answer.is_empty() {
            assert_eq!(stream.read(&mut bytes).unwrap(), 0);
        }
    });
    // The timeout is generous for a busy host. The case without a response does not wait for it.
    let patience = match answer {
        [] => Duration::from_millis(50),
        _ => Duration::from_secs(10),
    };
    let error = Client::new(&socket).with_timeout(patience).vms();
    let error = error.unwrap_err();
    thread.join().unwrap();
    fs::remove_file(socket).unwrap();
    error
}

#[test]
fn connection_errors_are_distinguished() {
    let error = Client::new(socket()).vms().unwrap_err();
    assert!(matches!(error, Error::NotConnected { .. }), "{error}");
    let error = error_for(b"");
    assert!(matches!(error, Error::TimedOut), "{error}");
    let error = error_for(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{");
    assert!(matches!(error, Error::Interrupted(_)), "{error}");
    let error = error_for(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
    assert!(matches!(error, Error::InvalidResponse(_)), "{error}");
}

#[test]
fn the_limits_apply_to_a_busy_process() {
    let socket = socket();
    let listener = UnixListener::bind(&socket).unwrap();
    rustix::net::listen(&listener, 0).unwrap();
    let _waiting: Vec<_> = iter::from_fn(|| connect_now(&socket).ok()).collect();
    let client = Client::new(&socket).with_timeout(Duration::from_millis(50));
    let error = client.vms().unwrap_err();
    assert!(matches!(error, Error::TimedOut), "{error}");
    let (cancellation, trigger) = io::pipe().unwrap();
    drop(trigger);
    let client = Client::new(&socket).with_cancellation(cancellation);
    let error = client.vms().unwrap_err();
    assert!(matches!(error, Error::Cancelled), "{error}");
    fs::remove_file(socket).unwrap();
}

#[test]
fn a_console_carries_input_and_output() {
    let served = Served::start();
    let client = &served.client;
    let error = client.console("web").unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    client.create(&request("/vmlinux")).unwrap();
    let mut console = client.console("web").unwrap();
    let mut printed = String::new();
    // The service closes the connection after this output.
    console.read_to_string(&mut printed).unwrap();
    assert_eq!(printed, "hello ");
}

#[test]
fn a_debugger_receives_replies() {
    let served = Served::start();
    let client = &served.client;
    let error = client.debugger("web").unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    client.create(&request("/vmlinux")).unwrap();
    let mut debugger = client.debugger("web").unwrap();
    let mut replies = String::new();
    // The service closes the connection after this output.
    debugger.read_to_string(&mut replies).unwrap();
    assert_eq!(replies, "+");
}

/// Returns a request for a VM with a vsock device.
fn request_with_vsock() -> CreateVm {
    let mut create = request("/vmlinux").started();
    if let VmOrigin::Spec(spec) = &mut create.origin {
        spec.vsock = Some(serde_json::from_str(r#"{ "cid": 3 }"#).unwrap());
    }
    create
}

/// Connects to an open port and to a closed one of a VM with a vsock device.
fn connect_to_ports(client: &Client) {
    let mut program = client.connect_to_guest("web", 1024, LONG).unwrap();
    program.write_all(b"hello").unwrap();
    program.shutdown(Shutdown::Write).unwrap();
    let mut echo = String::new();
    program.read_to_string(&mut echo).unwrap();
    assert_eq!(echo, "hello");
    let error = client.connect_to_guest("web", 1, Duration::from_secs(1));
    let error = error.unwrap_err();
    let reason = Refusal::PortClosed;
    assert!(
        matches!(&error, VsockError::Refused { port: 1, reason: actual } if *actual == reason),
        "{error}"
    );
}

#[test]
fn programs_in_the_guest_are_reachable_over_the_api() {
    let served = Served::start();
    let client = &served.client;
    client.create(&request_with_vsock()).unwrap();
    connect_to_ports(client);
}

#[test]
fn a_vsock_connection_requires_a_vsock_device() {
    let served = Served::start();
    let client = &served.client;
    client.create(&request("/vmlinux").started()).unwrap();
    let error = client.guest_agent("web").wait_until_ready().unwrap_err();
    let AgentError::NotReached(VsockError::NotRequested(error)) = error else {
        panic!("{error}");
    };
    assert_eq!(error.code(), Some(ErrorCode::NoVsock));
}
