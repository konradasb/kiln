//! The metadata service, which the guest accesses over a separate network card.

use std::iter;
use std::sync::Arc;
use std::time::{Duration, Instant};

use arbitrary::{Arbitrary, Unstructured};
use kiln_metadata::MetadataService;
use serde_json::json;

/// The maximum size of a frame to the guest.
const MAX_FRAME_SIZE: usize = 1514;

/// The maximum number of response frames to one frame. They fill a window of 64 KiB for any segment
/// size.
const MAX_FRAMES: usize = 65_536 / 88 + 16;

/// The number of ports for the connections of the guest.
const PORT_COUNT: u8 = 32;

/// The port of connections that request a token for the actions of the guest.
const TOKEN_PORT: u8 = 32;

/// The port of the connection that checks the service after all actions.
const LAST_PORT: u8 = 33;

/// The lifetime of each token.
const LIFETIME: Duration = Duration::from_secs(9);

/// The TCP flag of the first segment.
const SYN: u8 = 1 << 1;

/// The TCP flag of all later segments.
const ACK: u8 = 1 << 4;

/// An action of the guest.
#[derive(Arbitrary, Debug)]
enum Action<'data> {
    /// Opens a connection, and sends a valid request with a token.
    Get {
        /// The source port.
        port: u8,
        /// The offset of the first sequence number, which tells connections on a port apart.
        start: i16,
        /// The path without its first slash.
        path: &'data str,
        /// Whether the guest accepts JSON.
        accepts_json: bool,
    },
    /// Sends a segment.
    Segment(SentSegment<'data>),
    /// Sends arbitrary bytes to the service address, as IPv4 or ARP.
    Frame(bool, &'data [u8]),
    /// Receives frames.
    Take(u8),
    /// Waits for this number of seconds.
    Wait(u8),
    /// Requests a new token for later requests.
    Renew,
}

/// A segment from the guest.
#[derive(Arbitrary, Debug)]
struct SentSegment<'data> {
    /// The source port, from a small range so that connections overlap.
    port: u8,
    /// Whether the destination port is one without a service.
    is_for_other: bool,
    /// The offset from the correct sequence number.
    sequence: i16,
    /// The offset from the correct acknowledgment number.
    acknowledgment: i16,
    /// The flags.
    flags: u8,
    /// The window size.
    window: u16,
    /// The options.
    options: [u8; 4],
    /// The payload.
    payload: Payload<'data>,
}

/// The payload of a segment.
#[derive(Arbitrary, Debug)]
enum Payload<'data> {
    /// Arbitrary bytes.
    Any(&'data [u8]),
    /// A request for a token.
    Token,
    /// A complete or partial request.
    Request(&'data str, bool),
}

impl Payload<'_> {
    /// Returns the bytes of the payload.
    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Any(bytes) => bytes.to_vec(),
            Self::Token => {
                b"PUT /latest/api/token HTTP/1.1\r\nX-metadata-token-ttl-seconds: 9\r\n\r\n".into()
            }
            Self::Request(path, is_whole) => {
                let end = if *is_whole { "\r\n\r\n" } else { "\r\n" };
                format!("GET /{path} HTTP/1.1{end}").into()
            }
        }
    }
}

/// Returns the segments that open a connection and send a request.
fn exchange(port: u8, start: i16, request: &[u8]) -> [Vec<u8>; 2] {
    let segment = |sequence, flags, content| {
        let segment = SentSegment {
            port,
            is_for_other: false,
            sequence,
            acknowledgment: sequence,
            flags,
            window: u16::MAX,
            options: [0; 4],
            payload: Payload::Any(content),
        };
        segment.frame()
    };
    [
        segment(start, SYN, &[]),
        segment(start.wrapping_add(1), ACK, request),
    ]
}

/// A guest and its metadata service.
struct Guest {
    /// The service.
    service: MetadataService,
    /// The current time.
    now: Instant,
    /// The newest token. The tokens are random, so a fuzzer can never guess one.
    token: String,
    /// The time at which the token expires.
    token_end: Instant,
    /// The number of connections for tokens and for the last check. Each has another sequence
    /// number, because the service would otherwise take it for the previous one on its port.
    count: i16,
}

impl Guest {
    /// Creates a service, and requests a token.
    fn new() -> Self {
        // The names are short, so that a fuzzer finds them easily.
        let metadata = json!({ "n": "web", "l": "x".repeat(5000), "t": { "a": [1] } });
        let now = Instant::now();
        let mut guest = Self {
            service: MetadataService::new(Arc::new(metadata)),
            now,
            token: String::new(),
            token_end: now,
            count: 0,
        };
        guest.renew_token();
        guest
    }

    /// Requests a token.
    fn renew_token(&mut self) {
        let (head, token) = self.ask(TOKEN_PORT, &Payload::Token.bytes());
        assert!(head.contains(" 200 OK\r\n"), "{head}");
        self.token = token;
        self.token_end = self.now + LIFETIME;
    }

    /// Sends a request over a new connection on this port. Returns the head and the body of the
    /// response, which must fit into one segment.
    fn ask(&mut self, port: u8, request: &[u8]) -> (String, String) {
        // The service drops replies while too many wait.
        take(&mut self.service, usize::MAX);
        self.count = self.count.wrapping_add(1);
        for frame in exchange(port, self.count, request) {
            self.service.receive(&frame, self.now);
        }
        let mut frames = iter::from_fn(|| self.service.next_frame());
        let response = frames.find_map(|frame| {
            if frame.get(36..38) != Some(&[0, port]) {
                return None;
            }
            let text = String::from_utf8_lossy(&frame);
            let (head, body) = text.split_once("\r\n\r\n")?;
            Some((head.to_owned(), body.to_owned()))
        });
        response.unwrap()
    }

    /// Performs an action.
    fn perform(&mut self, action: Action<'_>) {
        let frame = match action {
            Action::Get {
                port,
                start,
                path,
                accepts_json,
            } => {
                let request = get(path, &self.token, accepts_json);
                let [first, second] = exchange(port % PORT_COUNT, start, &request);
                self.service.receive(&first, self.now);
                second
            }
            Action::Take(count) => return take(&mut self.service, count.into()),
            Action::Wait(seconds) => {
                self.now += Duration::from_secs(seconds.into());
                return;
            }
            Action::Renew => return self.renew_token(),
            Action::Frame(is_ip, content) => any_frame(is_ip, content),
            Action::Segment(segment) => SentSegment {
                port: segment.port % PORT_COUNT,
                ..segment
            }
            .frame(),
        };
        // The network card filters all other frames.
        if MetadataService::is_for(&frame) {
            self.service.receive(&frame, self.now);
        }
    }

    /// Checks that the service returns a value exactly if the token is valid.
    fn check(&mut self) {
        let (head, body) = self.ask(LAST_PORT, &get("n", &self.token, false));
        if self.now < self.token_end {
            assert!(head.contains(" 200 OK\r\n") && body == "web", "{head}");
        } else {
            assert!(head.contains(" 401 "), "{head}");
        }
    }
}

/// Returns a request for a value.
fn get(path: &str, token: &str, accepts_json: bool) -> Vec<u8> {
    let kind = if accepts_json {
        "application/json"
    } else {
        "*/*"
    };
    format!("GET /{path} HTTP/1.1\r\nX-metadata-token: {token}\r\nAccept: {kind}\r\n\r\n").into()
}

/// Runs arbitrary actions of a guest on the metadata service. Afterwards, the service still answers
/// requests, but only those with a valid token.
pub fn metadata(data: &[u8]) {
    let mut guest = Guest::new();
    let mut input = Unstructured::new(data);
    while let Ok(action) = Action::arbitrary(&mut input) {
        guest.perform(action);
        if input.is_empty() {
            break;
        }
    }
    guest.check();
}

/// Receives this many frames, or all.
fn take(service: &mut MetadataService, count: usize) {
    for taken in 0..count {
        let Some(frame) = service.next_frame() else {
            return;
        };
        assert!(frame.len() <= MAX_FRAME_SIZE);
        // The service has at most 16 connections, each with its own window.
        assert!(
            taken < MAX_FRAMES * 16 + 16,
            "the service sends without end"
        );
    }
}

/// Returns a frame for the service with this payload.
fn any_frame(is_ip: bool, content: &[u8]) -> Vec<u8> {
    let mut frame = vec![2; 12];
    frame.extend(if is_ip { [8, 0] } else { [8, 6] });
    frame.extend(content);
    let place = if is_ip { 30..34 } else { 38..42 };
    if let Some(place) = frame.get_mut(place) {
        place.copy_from_slice(&[169, 254, 169, 254]);
    }
    frame
}

impl SentSegment<'_> {
    /// Returns the frame of the segment.
    fn frame(&self) -> Vec<u8> {
        let payload = self.payload.bytes();
        let number = |offset: i16| 1000_u32.wrapping_add_signed(offset.into()).to_be_bytes();
        let size = u16::try_from(44 + payload.len()).unwrap_or(u16::MAX);
        let service = if self.is_for_other { 81 } else { 80 };
        let mut content = vec![0x45, 0];
        content.extend(size.to_be_bytes());
        content.extend([0, 0, 0x40, 0, 64, 6, 0, 0, 10, 0, 0, 2, 0, 0, 0, 0]);
        content.extend([0, self.port, 0, service]);
        content.extend(number(self.sequence));
        content.extend(number(self.acknowledgment));
        content.extend([0x60, self.flags]);
        content.extend(self.window.to_be_bytes());
        content.extend([0; 4]);
        content.extend(self.options);
        content.extend(payload);
        any_frame(true, &content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detects a target whose requests are all refused.
    #[test]
    fn a_request_with_a_token_returns_a_value() {
        let mut guest = Guest::new();
        for (path, accepts_json, value) in [("n", false, "web"), ("t/a", true, "[1]")] {
            let (head, body) = guest.ask(0, &get(path, &guest.token, accepts_json));
            assert!(head.contains(" 200 OK\r\n"), "{head}");
            assert_eq!(body, value);
        }
    }

    #[test]
    fn a_token_expires_and_can_be_renewed() {
        let mut guest = Guest::new();
        for seconds in [8, 1] {
            guest.perform(Action::Wait(seconds));
            guest.check();
        }
        assert!(guest.now >= guest.token_end);
        guest.perform(Action::Renew);
        assert!(guest.now < guest.token_end);
        guest.check();
    }
}
