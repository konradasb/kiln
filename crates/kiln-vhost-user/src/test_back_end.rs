//! A back end in a thread of the test, which can hold requests, change its registers and end at any
//! time.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod served_queues;
mod state_transfer;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use zerocopy::{FromBytes, IntoBytes};

use crate::message::{
    Answer, CONFIGURATION_CHANGED, ConfigurationPart, HAS_PROTOCOL_FEATURES, Header,
    QueueAddresses, QueueNumber, RecordLayout, Request, protocol,
};
use crate::transfer::{Message, receive, send};
use served_queues::ServedQueues;
pub use state_transfer::StateFault;
use state_transfer::StateTransfers;

/// The maximum time between two checks of the controls.
const TURN: Duration = Duration::from_millis(5);

/// The time limit for a message.
pub(crate) const DEADLINE: Duration = Duration::from_secs(10);

/// The size of a sector.
const SECTOR: usize = 512;

/// The device of a back end.
#[derive(Clone, Debug)]
pub enum Service {
    /// A disk with this content.
    Disk(Arc<Mutex<Vec<u8>>>),
    /// An entropy source that returns this byte.
    Entropy(u8),
    /// A network that discards all frames, and never delivers one.
    Network,
    /// A console that appends the output of the guest to this text, and never has input. The text
    /// is the state of the back end.
    Console(Arc<Mutex<Vec<u8>>>),
}

/// The settings and the state that the test can change.
#[derive(Debug)]
struct Controls {
    /// The device.
    service: Service,
    /// The features of the device.
    features: u64,
    /// The features of the protocol.
    protocol_features: u64,
    /// The features that the front end has accepted.
    accepted: AtomicU64,
    /// The configuration space.
    registers: Mutex<Vec<u8>>,
    /// Whether the configuration space has a change that the front end does not know.
    is_changed: AtomicBool,
    /// Whether requests stay in flight.
    holds_requests: AtomicBool,
    /// Whether the newest request in flight has to be completed.
    returns_newest: AtomicBool,
    /// The number of requests in flight.
    held_count: AtomicUsize,
    /// The number of completed requests.
    completed_count: AtomicUsize,
    /// The number of connections so far.
    connection_count: AtomicUsize,
    /// The indices of the enabled queues of the current connection.
    enabled: Mutex<BTreeSet<u32>>,
    /// The fault in the transfer of the state, if there is one.
    state_fault: Mutex<Option<StateFault>>,
    /// Whether the thread violates the protocol, and does nothing afterwards.
    has_failed: AtomicBool,
    /// Whether the back end closes the connection at the next stop of a queue.
    leaves_at_stop: AtomicBool,
    /// Whether the thread has to end.
    has_ended: AtomicBool,
}

/// A back end that listens on a Unix socket. It ends when this value is dropped.
#[derive(Debug)]
pub struct TestBackEnd {
    /// The path of the socket.
    path: PathBuf,
    /// The controls.
    controls: Arc<Controls>,
    /// The thread.
    thread: Option<JoinHandle<()>>,
}

impl TestBackEnd {
    /// Starts a back end for a device with these features.
    ///
    /// # Panics
    ///
    /// Panics if the socket cannot be created.
    #[must_use]
    pub fn start(path: &Path, service: Service, features: u64) -> Self {
        Self::start_without(0, path, service, features)
    }

    /// Like [`Self::start`], without these features of the protocol.
    ///
    /// # Panics
    ///
    /// Panics if the socket cannot be created.
    #[must_use]
    pub fn start_without(
        missing_protocol_features: u64,
        path: &Path,
        service: Service,
        features: u64,
    ) -> Self {
        // The socket of an earlier back end may still exist.
        let _ = fs::remove_file(path);
        let listener = UnixListener::bind(path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut registers = vec![0; 60];
        if let Service::Disk(content) = &service {
            let size = content.lock().unwrap().len();
            set_capacity(&mut registers, size);
        }
        let controls = Arc::new(Controls {
            service,
            features,
            protocol_features: protocol::ALL & !missing_protocol_features,
            accepted: AtomicU64::new(0),
            registers: Mutex::new(registers),
            is_changed: AtomicBool::new(false),
            holds_requests: AtomicBool::new(false),
            returns_newest: AtomicBool::new(false),
            held_count: AtomicUsize::new(0),
            completed_count: AtomicUsize::new(0),
            connection_count: AtomicUsize::new(0),
            enabled: Mutex::default(),
            state_fault: Mutex::default(),
            has_failed: AtomicBool::new(false),
            leaves_at_stop: AtomicBool::new(false),
            has_ended: AtomicBool::new(false),
        });
        let thread = thread::Builder::new().name("back-end".to_owned());
        let of_thread = Arc::clone(&controls);
        let thread = thread.spawn(move || accept(&listener, &of_thread));
        Self {
            path: path.to_owned(),
            controls,
            thread: Some(thread.unwrap()),
        }
    }

    /// Sets whether new requests stay in flight. The requests in flight are completed after the
    /// end of this mode, the newest first.
    pub fn hold_requests(&self, holds_requests: bool) {
        let holds = &self.controls.holds_requests;
        holds.store(holds_requests, Ordering::SeqCst);
    }

    /// Completes the newest request in flight.
    pub fn return_newest(&self) {
        let returns = &self.controls.returns_newest;
        returns.store(true, Ordering::SeqCst);
        wait_until(|| !returns.load(Ordering::SeqCst));
    }

    /// Waits until this number of requests is in flight.
    ///
    /// # Panics
    ///
    /// Panics after a timeout.
    pub fn wait_for_held(&self, count: usize) {
        wait_until(|| self.controls.held_count.load(Ordering::SeqCst) == count);
    }

    /// Returns the number of completed requests.
    #[must_use]
    pub fn completed_count(&self) -> usize {
        self.controls.completed_count.load(Ordering::SeqCst)
    }

    /// Waits until a front end has connected this number of times.
    ///
    /// # Panics
    ///
    /// Panics after a timeout.
    pub fn wait_for_connections(&self, count: usize) {
        wait_until(|| self.controls.connection_count.load(Ordering::SeqCst) >= count);
    }

    /// Returns the number of connections so far.
    #[must_use]
    pub fn connection_count(&self) -> usize {
        self.controls.connection_count.load(Ordering::SeqCst)
    }

    /// Returns the features that the front end has accepted.
    #[must_use]
    pub fn accepted_features(&self) -> u64 {
        self.controls.accepted.load(Ordering::SeqCst)
    }

    /// Waits until a front end has enabled exactly the first `count` queues.
    ///
    /// # Panics
    ///
    /// Panics after a timeout.
    pub fn wait_for_queues(&self, count: u32) {
        let expected: BTreeSet<_> = (0..count).collect();
        wait_until(|| *self.controls.enabled.lock().unwrap() == expected);
    }

    /// Returns the indices of the enabled queues of the current connection.
    ///
    /// # Panics
    ///
    /// Panics if the thread of the back end has panicked.
    #[must_use]
    pub fn enabled_queues(&self) -> Vec<u32> {
        let enabled = self.controls.enabled.lock().unwrap();
        enabled.iter().copied().collect()
    }

    /// Causes a fault in each following transfer of the state, or ends this.
    ///
    /// # Panics
    ///
    /// Panics if the thread of the back end has panicked.
    pub fn set_state_fault(&self, fault: Option<StateFault>) {
        *self.controls.state_fault.lock().unwrap() = fault;
    }

    /// Makes the back end violate the protocol without closing its connection, or ends this state.
    pub fn set_failed(&self, has_failed: bool) {
        self.controls.has_failed.store(has_failed, Ordering::SeqCst);
    }

    /// Makes the back end close the connection once, instead of stopping a queue.
    pub fn leave_at_stop(&self) {
        self.controls.leaves_at_stop.store(true, Ordering::SeqCst);
    }

    /// Changes the size of the disk, and notifies the front end, which must be connected.
    ///
    /// # Panics
    ///
    /// Panics if the device is not a disk, or after a timeout.
    pub fn resize(&self, size: usize) {
        let Service::Disk(content) = &self.controls.service else {
            unreachable!("only a disk has a size");
        };
        content.lock().unwrap().resize(size, 0);
        set_capacity(&mut self.controls.registers.lock().unwrap(), size);
        let is_changed = &self.controls.is_changed;
        is_changed.store(true, Ordering::SeqCst);
        wait_until(|| !is_changed.load(Ordering::SeqCst));
    }
}

impl Drop for TestBackEnd {
    fn drop(&mut self) {
        self.controls.has_ended.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            // The thread reports its panic itself.
            let _ = thread.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

/// Waits until a condition is met.
///
/// # Panics
///
/// Panics after a timeout.
fn wait_until(is_met: impl Fn() -> bool) {
    let start = Instant::now();
    while !is_met() {
        assert!(start.elapsed() < DEADLINE, "the back end does not respond");
        thread::sleep(Duration::from_millis(1));
    }
}

/// Writes the capacity of a disk to its registers.
fn set_capacity(registers: &mut [u8], size: usize) {
    let sectors = u64::try_from(size / SECTOR).unwrap();
    registers[..8].copy_from_slice(&sectors.to_le_bytes());
}

/// Serves one front end after the other.
fn accept(listener: &UnixListener, controls: &Controls) {
    while !controls.has_ended.load(Ordering::SeqCst) {
        wait_for(&[PollFd::new(listener, PollFlags::IN)]);
        if let Ok((socket, _)) = listener.accept() {
            socket.set_nonblocking(true).unwrap();
            controls.connection_count.fetch_add(1, Ordering::SeqCst);
            controls.enabled.lock().unwrap().clear();
            let mut connection = FrontEnd::new(&socket, controls);
            let mut is_connected = true;
            while is_connected && !controls.has_ended.load(Ordering::SeqCst) {
                is_connected = connection.turn().is_some();
            }
        }
    }
}

/// Waits until a file is ready, or until the next check of the controls.
fn wait_for(files: &[PollFd<'_>]) {
    let turn = Timespec::try_from(TURN).unwrap();
    let _ = poll(&mut files.to_vec(), Some(&turn));
}

/// A connected front end.
struct FrontEnd<'a> {
    /// The connection.
    socket: &'a UnixStream,
    /// The controls.
    controls: &'a Controls,
    /// The features of the protocol that the front end has accepted.
    protocol_features: u64,
    /// The socket for requests to the front end.
    requests: Option<UnixStream>,
    /// The memory and the queues.
    queues: ServedQueues<'a>,
    /// The transfer of the state.
    transfers: StateTransfers<'a>,
}

impl<'a> FrontEnd<'a> {
    /// Returns a front end that has not sent anything.
    fn new(socket: &'a UnixStream, controls: &'a Controls) -> Self {
        Self {
            socket,
            controls,
            protocol_features: 0,
            requests: None,
            queues: ServedQueues::new(controls),
            transfers: StateTransfers::new(controls),
        }
    }

    /// Handles a message, and serves the queues. Returns `None` at the end of the connection.
    fn turn(&mut self) -> Option<()> {
        let has_failed = || self.controls.has_failed.load(Ordering::SeqCst);
        if has_failed() {
            // The front end has not sent a request.
            rustix::net::send(self.socket, &[0], rustix::net::SendFlags::empty()).unwrap();
            while has_failed() {
                thread::sleep(Duration::from_millis(1));
            }
        }
        let mut files = vec![PollFd::new(self.socket, PollFlags::IN)];
        files.extend(self.queues.events());
        wait_for(&files);
        let mut byte = [0];
        let next = rustix::net::recv(self.socket, &mut byte, rustix::net::RecvFlags::PEEK);
        match next {
            Ok((0, _)) => return None,
            Ok(_) => {
                let deadline = Instant::now() + DEADLINE;
                let message = receive(self.socket, deadline, "a message", |_| Ok(())).ok()?;
                self.handle(message, deadline)?;
            }
            Err(_) => {}
        }
        self.queues.serve();
        if self.controls.is_changed.swap(false, Ordering::SeqCst) {
            self.report_change();
        }
        Some(())
    }

    /// Handles a message. A front end that uses a feature without an agreement causes a panic,
    /// which closes the connection.
    fn handle(&mut self, message: Message, deadline: Instant) -> Option<()> {
        let Message {
            header,
            payload,
            mut files,
        } = message;
        let controls = self.controls;
        let is = |request: Request| header.request == request.number();
        let number = |payload: &[u8]| QueueNumber::read_from_bytes(payload).unwrap();
        let agreed = self.protocol_features;
        let has_agreed = |feature: u64| agreed & feature != 0;
        assert!(!header.needs_reply() || has_agreed(protocol::RESULTS));
        let mut reply = None;
        let mut file = None;
        if is(Request::Features) {
            reply = Some(controls.features.as_bytes().to_vec());
        } else if is(Request::ProtocolFeatures) {
            reply = Some(controls.protocol_features.as_bytes().to_vec());
        } else if is(Request::AcceptProtocolFeatures) {
            self.protocol_features = u64::read_from_bytes(&payload).unwrap();
            assert_eq!(self.protocol_features & !controls.protocol_features, 0);
        } else if is(Request::QueueCount) {
            assert!(has_agreed(protocol::QUEUE_COUNT));
            reply = Some(8_u64.as_bytes().to_vec());
        } else if is(Request::Memory) {
            self.queues.set_memory(&payload, files);
        } else if is(Request::WriteLog) {
            self.queues.set_log(&payload, files.pop().unwrap());
            // The reply has no defined content. This back end behaves like DPDK.
            reply = Some(Vec::new());
        } else if is(Request::AcceptFeatures) {
            let features = u64::read_from_bytes(&payload).unwrap();
            assert_eq!(features & !controls.features, 0);
            // Without this feature, the queues would run without a request to enable them.
            assert_ne!(features & HAS_PROTOCOL_FEATURES, 0);
            self.queues.features = features;
            controls.accepted.store(features, Ordering::SeqCst);
        } else if is(Request::QueueSize) {
            self.queues.set_size(number(&payload));
        } else if is(Request::QueueAddresses) {
            let addresses = QueueAddresses::read_from_bytes(&payload).unwrap();
            self.queues.set_addresses(addresses);
        } else if is(Request::QueuePosition) {
            self.queues.set_position(number(&payload));
        } else if is(Request::QueueInterrupt) {
            self.queues.set_interrupt(&payload, files.pop().unwrap());
        } else if is(Request::StartQueue) {
            self.queues.start(&payload, files.pop().unwrap());
        } else if is(Request::EnableQueue) {
            let QueueNumber { index, number } = number(&payload);
            let mut enabled = controls.enabled.lock().unwrap();
            if number == 1 {
                enabled.insert(index);
            } else {
                enabled.remove(&index);
            }
        } else if is(Request::StopQueue) {
            if controls.leaves_at_stop.swap(false, Ordering::SeqCst) {
                return None;
            }
            let QueueNumber { index, .. } = number(&payload);
            let number = self.queues.stop(index).into();
            reply = Some(QueueNumber { index, number }.as_bytes().to_vec());
        } else if is(Request::BackEndSocket) {
            assert!(has_agreed(protocol::BACK_END_REQUESTS));
            self.requests = files.pop().map(UnixStream::from);
        } else if is(Request::Configuration) {
            let (part, rest) = payload.split_at(size_of::<ConfigurationPart>());
            let registers = controls.registers.lock().unwrap();
            reply = Some([part, &registers[..rest.len()]].concat());
        } else if is(Request::NewRecord) {
            let layout = RecordLayout::read_from_bytes(&payload).unwrap();
            let (layout, record) = served_queues::new_record(layout);
            reply = Some(layout.as_bytes().to_vec());
            file = Some(record);
        } else if is(Request::Record) {
            self.queues.record = files.pop().map(File::from);
        } else if is(Request::StateTransfer) {
            assert!(!self.queues.are_running(), "the device is not suspended");
            let (result, own_file) = self.transfers.begin(&payload, files.pop().unwrap());
            reply = Some(result.as_bytes().to_vec());
            file = own_file.map(File::from);
        } else if is(Request::StateCheck) {
            reply = Some(self.transfers.result().as_bytes().to_vec());
        }
        let result = header.needs_reply().then(|| vec![0; 8]);
        if let Some(reply) = reply.or(result) {
            let size = u32::try_from(reply.len()).unwrap();
            let header = Header::of_reply(header.request, size);
            let message = [header.as_bytes(), &reply].concat();
            let files: Vec<_> = file.iter().map(std::os::fd::AsFd::as_fd).collect();
            send(self.socket, &message, &files, deadline, "a reply").ok()?;
        }
        self.transfers.go_on();
        Some(())
    }

    /// Reports a change of the configuration space, and waits for the answer.
    fn report_change(&self) {
        let Some(requests) = &self.requests else {
            return;
        };
        let deadline = Instant::now() + DEADLINE;
        let header = Header::of_request(CONFIGURATION_CHANGED, Answer::Needed, 0);
        send(requests, header.as_bytes(), &[], deadline, "a change").unwrap();
        requests.set_nonblocking(true).unwrap();
        let answer = receive(requests, deadline, "a change", |_| Ok(())).unwrap();
        assert!(answer.header.is_reply_to(CONFIGURATION_CHANGED));
        assert_eq!(answer.payload, [0; 8]);
    }
}
