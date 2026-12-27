//! The metadata service, which the guest accesses over a separate network card.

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

/// An action of the guest.
#[derive(Arbitrary, Debug)]
enum Action<'data> {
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

/// Runs arbitrary actions of a guest on the metadata service.
pub fn metadata(data: &[u8]) {
    let metadata = json!({ "name": "web", "long": "x".repeat(5000), "table": { "a": [1] } });
    let mut service = MetadataService::new(Arc::new(metadata));
    let now = Instant::now();
    let mut input = Unstructured::new(data);
    while let Ok(action) = Action::arbitrary(&mut input) {
        let frame = match action {
            Action::Take(count) => {
                take(&mut service, count.into());
                continue;
            }
            Action::Frame(is_ip, content) => any_frame(is_ip, content),
            Action::Segment(segment) => segment.frame(),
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
        content.extend([0, self.port % 32, 0, service]);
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
