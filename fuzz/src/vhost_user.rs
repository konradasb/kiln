//! The front end for vhost-user devices, with an arbitrary back end.
//!
//! Random bytes would fail at the first message. The back end therefore replies correctly to most
//! requests, and the input decides where it deviates. It closes the connection at the end of its
//! input, so no exchange reaches its time limit.

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use arbitrary::{Arbitrary, Unstructured};
use kiln_units::ByteSize;
use kiln_unix_socket::{receive_with_files, send_with_files};
use kiln_vhost_user::{VhostUser, VhostUserSettings, default_queue_count};
use kiln_virtio::{Device, DeviceKind, DeviceUnderTest};

/// The size of a header: the request, the flags and the size of the payload.
const HEADER_SIZE: usize = 12;

/// The flags of a reply.
const REPLY: u32 = 0b101;

/// The flag of a request that needs a result.
const NEEDS_REPLY: u32 = 1 << 3;

/// The maximum time until the device returns its queues.
const DEADLINE: Duration = Duration::from_secs(5);

/// The maximum size of the state of the back end.
const MAX_STATE_SIZE: ByteSize = ByteSize::from_bytes(64);

/// The device types.
const KINDS: [DeviceKind; 9] = [
    DeviceKind::Block,
    DeviceKind::Network,
    DeviceKind::FileSystem,
    DeviceKind::Scsi,
    DeviceKind::Entropy,
    DeviceKind::Console,
    DeviceKind::Sound,
    DeviceKind::I2c,
    DeviceKind::Gpio,
];

/// The device and the features that the back end reports.
#[derive(Arbitrary, Debug)]
struct Setup {
    /// The device type.
    kind: u8,
    /// The number of queues beyond the default, or of queue pairs for a network card.
    more_queues: u8,
    /// The features that the back end lacks.
    missing_features: u64,
    /// The features of the protocol that the back end lacks.
    missing_protocol_features: u16,
    /// The features that the driver does not accept.
    refused: u64,
}

/// The reaction of the back end to a request.
#[derive(Arbitrary, Debug)]
enum Reaction {
    /// Replies correctly. This is the most frequent reaction.
    Reply(#[allow(dead_code, reason = "only its size matters")] u8),
    /// Also replies correctly.
    ReplyToo,
    /// Replies with this payload.
    Payload(Vec<u8>),
    /// Overwrites a part of the correct reply.
    Overwrite {
        /// The position.
        offset: u8,
        /// The bytes.
        bytes: [u8; 4],
    },
    /// Sends a request on the second socket, before the correct reply.
    Ask {
        /// The request and the flags.
        start: [u8; 2],
        /// The payload.
        payload: Vec<u8>,
    },
    /// Sends these bytes, and closes the connection.
    Bytes(Vec<u8>),
}

/// The back end.
struct BackEnd<'a> {
    /// The input.
    input: Unstructured<'a>,
    /// The features of the device.
    features: u64,
    /// The features of the protocol.
    protocol_features: u64,
    /// The socket for requests to the front end.
    requests: Option<UnixStream>,
}

impl BackEnd<'_> {
    /// Serves a front end until one side closes the connection.
    fn serve(&mut self, socket: &UnixStream) -> Option<()> {
        loop {
            let mut header = [0; HEADER_SIZE];
            let mut files = Vec::new();
            let count = receive_with_files(socket, &mut header, &mut files).ok()?;
            { socket }.read_exact(&mut header[count..]).ok()?;
            let field = |index: usize| {
                let bytes = header[index * 4..][..4].try_into().unwrap();
                u32::from_ne_bytes(bytes)
            };
            let (request, flags) = (field(0), field(1));
            let mut payload = vec![0; usize::try_from(field(2)).unwrap()];
            { socket }.read_exact(&mut payload).ok()?;
            if request == 21 {
                self.requests = files.pop().map(UnixStream::from);
            }
            if self.input.is_empty() {
                return None;
            }
            if request == 42 {
                // The state, unless the front end sends it.
                let state = Vec::arbitrary(&mut self.input).unwrap_or_default();
                let target = files.pop().map(UnixStream::from);
                let _ = target.map(|mut target| target.write_all(&state));
            }
            let (reply, file) = self.reply_to(request, &payload);
            let reply = reply.or((flags & NEEDS_REPLY != 0).then(|| vec![0; 8]));
            if let Some(reply) = reply {
                self.react(socket, request, reply, file.as_ref())?;
            }
        }
    }

    /// Returns the correct reply to a request, if it has one.
    fn reply_to(&self, request: u32, payload: &[u8]) -> (Option<Vec<u8>>, Option<OwnedFd>) {
        let number = |number: u64| Some(number.to_ne_bytes().to_vec());
        let reply = match request {
            1 => number(self.features),
            15 => number(self.protocol_features),
            17 => number(8),
            // The content of the reply for the write log is not defined.
            6 => Some(Vec::new()),
            // The position of a queue, and the configuration space.
            11 | 24 => Some(payload.to_vec()),
            // The front end keeps its own file for the state.
            42 => number(1 << 8),
            43 => number(0),
            31 => {
                let file = fs::File::open("/dev/null").unwrap();
                return (Some(payload.to_vec()), Some(file.into()));
            }
            _ => None,
        };
        (reply, None)
    }

    /// Sends a reply, or something else.
    fn react(
        &mut self,
        socket: &UnixStream,
        request: u32,
        mut reply: Vec<u8>,
        file: Option<&OwnedFd>,
    ) -> Option<()> {
        match Reaction::arbitrary(&mut self.input).ok()? {
            Reaction::Reply(_) | Reaction::ReplyToo => {}
            Reaction::Payload(payload) => reply = payload,
            Reaction::Overwrite { offset, bytes } => {
                let places = reply.iter_mut().skip(offset.into());
                places.zip(bytes).for_each(|(place, byte)| *place = byte);
            }
            Reaction::Ask { start, payload } => {
                if let Some(requests) = &mut self.requests {
                    let size = u32::try_from(payload.len()).unwrap();
                    let fields = [start[0].into(), start[1].into(), size];
                    let header = fields.map(u32::to_ne_bytes).concat();
                    // The front end may have closed the socket.
                    let _ = requests.write_all(&[header, payload].concat());
                }
            }
            Reaction::Bytes(bytes) => {
                let _ = { socket }.write_all(&bytes);
                return None;
            }
        }
        let size = u32::try_from(reply.len()).unwrap();
        let header = [request, REPLY, size].map(u32::to_ne_bytes).concat();
        let files: Vec<_> = file.iter().map(|file| file.as_fd()).collect();
        let message = [header, reply].concat();
        let count = send_with_files(socket, &message, &files).ok()?;
        { socket }.write_all(&message[count..]).ok()
    }
}

/// Connects a device to an arbitrary back end, and uses, stops and resumes it.
pub fn vhost_user(data: &[u8]) {
    let mut input = Unstructured::new(data);
    let Ok(setup) = Setup::arbitrary(&mut input) else {
        return;
    };
    let path = env::temp_dir().join(format!("kiln-fuzz-vhost-user-{}", process::id()));
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    let has_ended = Arc::new(AtomicBool::new(false));
    let kind = KINDS[usize::from(setup.kind) % KINDS.len()];
    let queues_at_once = if kind == DeviceKind::Network { 2 } else { 1 };
    let more_queues = u16::from(setup.more_queues % 3) * queues_at_once;
    thread::scope(|scope| {
        let ends = Arc::clone(&has_ended);
        let mut back_end = BackEnd {
            input,
            features: !setup.missing_features,
            protocol_features: !u64::from(setup.missing_protocol_features),
            requests: None,
        };
        scope.spawn(move || {
            for socket in listener.incoming() {
                if ends.load(Ordering::SeqCst) {
                    break;
                }
                back_end.serve(&socket.unwrap());
                back_end.requests = None;
            }
        });
        let settings = VhostUserSettings {
            name: "fuzz".to_owned(),
            socket: path.clone(),
            kind,
            queue_count: default_queue_count(kind) + more_queues,
            queue_size: 16,
            mac_address: [2, 0, 0, 0, 0, 1],
        };
        if let Ok(device) = VhostUser::connect(settings) {
            use_device(device, setup.refused);
        }
        // The thread waits for a connection.
        has_ended.store(true, Ordering::SeqCst);
        drop(UnixStream::connect(&path));
    });
    let _ = fs::remove_file(&path);
}

/// Performs the actions of a driver, and pauses the VM in between.
fn use_device(device: VhostUser, refused: u64) {
    let accepted = device.features() & !refused;
    let last_queue = device.queue_sizes().len() - 1;
    let mut device = DeviceUnderTest::start(device, accepted);
    device.memory.open_write_log().unwrap();
    let start = DeviceUnderTest::<VhostUser>::DATA;
    device.ask(0, &[(start, 16)], &[(start + 0x1000, 513)]);
    // Selects two queue pairs, if this is the control queue of a network card.
    device.write(start + 0x2000, &[4, 0, 2, 0]);
    device.ask(last_queue, &[(start + 0x2000, 4)], &[(start + 0x3000, 1)]);
    for is_logged in [true, false] {
        // A back end without a log is lost. The next one starts with the newest setting.
        let _ = device.device.log_writes(is_logged);
        device.device.read_configuration(0, &mut [0; 64]);
        // Otherwise a request in flight would wait for the next back end.
        device.device.abandon_requests();
        let queues = device.device.stop().wait(DEADLINE).unwrap();
        if queues.iter().any(|active| active.queue.state().is_none()) {
            return;
        }
        let deadline = Instant::now() + DEADLINE;
        if let Ok(state) = device.device.save_state(MAX_STATE_SIZE, deadline) {
            assert!(state.len() <= MAX_STATE_SIZE.as_usize());
            let _ = device.device.load_state(&state, deadline);
        }
        device.resume(queues);
        device.notify(0);
    }
}
