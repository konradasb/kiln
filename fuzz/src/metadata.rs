//! The metadata service, which the guest accesses over a separate network card.

use std::iter;
use std::sync::Arc;
use std::time::Instant;

use arbitrary::{Arbitrary, Unstructured};
use kiln_metadata::MetadataService;
use serde_json::json;

/// The maximum size of a frame to the guest.
const MAX_FRAME_SIZE: usize = 1514;

/// The maximum number of response frames to one frame. They fill a window of 64 KiB for any segment
/// size.
const MAX_FRAMES: usize = 65_536 / 88 + 16;

/// The port of the connection that requests the first token. The other connections have lower ones.
const FIRST_PORT: u8 = 32;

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

/// Returns a service, and a token that it has issued. The tokens are random, so a fuzzer can never
/// guess one.
fn service_with_token(now: Instant) -> (MetadataService, String) {
    // The names are short, so that a fuzzer finds them easily.
    let metadata = json!({ "n": "web", "l": "x".repeat(5000), "t": { "a": [1] } });
    let mut service = MetadataService::new(Arc::new(metadata));
    for frame in exchange(FIRST_PORT, 0, &Payload::Token.bytes()) {
        service.receive(&frame, now);
    }
    let mut frames = iter::from_fn(|| service.next_frame());
    // The token is the whole body of the response, which fits into one segment.
    let token = frames.find_map(|frame| {
        let text = String::from_utf8_lossy(&frame);
        let (head, token) = text.split_once("\r\n\r\n")?;
        head.contains(" 200 OK\r\n").then(|| token.to_owned())
    });
    (service, token.unwrap())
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

/// Runs arbitrary actions of a guest on the metadata service.
pub fn metadata(data: &[u8]) {
    let now = Instant::now();
    let (mut service, token) = service_with_token(now);
    let mut input = Unstructured::new(data);
    while let Ok(action) = Action::arbitrary(&mut input) {
        let frame = match action {
            Action::Get {
                port,
                start,
                path,
                accepts_json,
            } => {
                let request = get(path, &token, accepts_json);
                let [first, second] = exchange(port % FIRST_PORT, start, &request);
                service.receive(&first, now);
                second
            }
            Action::Take(count) => {
                take(&mut service, count.into());
                continue;
            }
            Action::Frame(is_ip, content) => any_frame(is_ip, content),
            Action::Segment(segment) => SentSegment {
                port: segment.port % FIRST_PORT,
                ..segment
            }
            .frame(),
        };
        // The network card filters all other frames.
        if MetadataService::is_for(&frame) {
            service.receive(&frame, now);
        }
        if input.is_empty() {
            break;
        }
    }
    take(&mut service, usize::MAX);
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
        let now = Instant::now();
        for (path, accepts_json, value) in [("n", false, "web"), ("t/a", true, "[1]")] {
            let (mut service, token) = service_with_token(now);
            for frame in exchange(0, 0, &get(path, &token, accepts_json)) {
                service.receive(&frame, now);
            }
            let frames: Vec<_> = iter::from_fn(|| service.next_frame()).collect();
            let is_answer = |frame: &Vec<u8>| {
                let text = String::from_utf8_lossy(frame);
                text.contains(" 200 OK\r\n") && text.ends_with(value)
            };
            assert!(frames.iter().any(is_answer), "{path}");
        }
    }
}
