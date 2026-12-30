//! Tests with a simulated guest that implements TCP.

use proptest::prelude::*;
use serde_json::json;

use super::*;
use crate::frame::tests::{guest_frame, guest_question, read_answer};

/// A request for a token.
const TOKEN_REQUEST: &[u8] =
    b"PUT /latest/api/token HTTP/1.1\r\nX-metadata-token-ttl-seconds: 60\r\n\r\n";

/// The guest side of a connection.
struct Client {
    port: u16,
    start: u32,
    /// The number of bytes sent, including the flags.
    sent: u32,
    window: u16,
    /// The received data.
    received: Vec<u8>,
    /// Whether the service has closed the connection.
    is_ended: bool,
}

impl Client {
    /// Opens a connection.
    fn connect(service: &mut MetadataService, port: u16, segment_size: u16, window: u16) -> Self {
        let mut client = Self {
            port,
            start: u32::MAX - 20,
            sent: 0,
            window,
            received: Vec::new(),
            is_ended: false,
        };
        let first = Segment {
            max_segment_size: Some(segment_size),
            ..client.segment(flags::SYN, &[])
        };
        service.receive(&guest_frame((port, 80), &first), Instant::now());
        client.sent = 1;
        let answer = service.next_frame().unwrap();
        let (to, answer) = read_answer(&answer);
        assert_eq!((to, answer.flags), (port, flags::SYN | flags::ACK));
        assert_eq!(answer.max_segment_size, Some(1460));
        client.send(service, flags::ACK, &[]);
        client
    }

    /// Returns the next segment with this data.
    fn segment<'payload>(&self, flags: u8, payload: &'payload [u8]) -> Segment<'payload> {
        let received = u32::try_from(self.received.len()).unwrap();
        // The service uses the same initial sequence number.
        let next = received + 1 + u32::from(self.is_ended);
        Segment {
            sequence: self.start.wrapping_add(self.sent),
            acknowledgment: self.start.wrapping_add(next),
            flags,
            window: self.window,
            max_segment_size: None,
            payload,
        }
    }

    fn send(&mut self, service: &mut MetadataService, flags: u8, payload: &[u8]) {
        let frame = guest_frame((self.port, 80), &self.segment(flags, payload));
        service.receive(&frame, Instant::now());
        self.sent += u32::try_from(payload.len()).unwrap() + u32::from(flags & flags::FIN);
    }

    /// Processes a frame. Returns whether the frame was the expected one.
    fn take(&mut self, frame: &[u8]) -> bool {
        let (port, segment) = read_answer(frame);
        assert_eq!(port, self.port);
        assert!(!segment.has(flags::RST), "the connection was refused");
        let received = u32::try_from(self.received.len()).unwrap();
        let is_next = segment.sequence == self.start.wrapping_add(received + 1);
        if is_next && !self.is_ended {
            self.received.extend(segment.payload);
            self.is_ended = segment.has(flags::FIN);
        }
        is_next
    }

    /// Receives all frames, acknowledges each of them, and closes the connection.
    fn read_all(&mut self, service: &mut MetadataService) -> String {
        while let Some(frame) = service.next_frame() {
            self.take(&frame);
            self.send(service, flags::ACK, &[]);
        }
        assert!(self.is_ended);
        self.send(service, flags::FIN | flags::ACK, &[]);
        // The service acknowledges the FIN flag.
        while let Some(frame) = service.next_frame() {
            self.take(&frame);
        }
        String::from_utf8(self.received.clone()).unwrap()
    }
}

fn service() -> MetadataService {
    let metadata = json!({ "hostname": "web", "long": "x".repeat(10_000) });
    MetadataService::new(Arc::new(metadata))
}

/// Returns a request with a token.
fn request(service: &mut MetadataService, path: &str) -> Vec<u8> {
    let mut client = Client::connect(service, 999, 1460, 60_000);
    client.send(service, flags::ACK, TOKEN_REQUEST);
    let answer = client.read_all(service);
    let token = answer.split_once("\r\n\r\n").unwrap().1;
    format!("GET {path} HTTP/1.1\r\nX-metadata-token: {token}\r\n\r\n").into_bytes()
}

#[test]
fn a_guest_reads_over_connections_of_its_own() {
    let mut service = service();
    let get = request(&mut service, "/hostname");
    assert!(!service.is_busy());
    let mut one = Client::connect(&mut service, 1, 1460, 60_000);
    let mut other = Client::connect(&mut service, 2, 1460, 60_000);
    one.send(&mut service, flags::ACK, &get);
    assert!(one.read_all(&mut service).ends_with("\r\n\r\nweb"));
    service.replace(Arc::new(json!({ "hostname": "web-1" })));
    other.send(&mut service, flags::ACK, &get);
    assert!(other.read_all(&mut service).ends_with("\r\n\r\nweb-1"));
    assert!(!service.is_busy());
}

#[test]
fn a_guest_can_end_right_after_its_request() {
    let mut service = service();
    let get = request(&mut service, "/hostname");
    let mut client = Client::connect(&mut service, 1, 1460, 60_000);
    client.send(&mut service, flags::FIN | flags::ACK, &get);
    while let Some(frame) = service.next_frame() {
        client.take(&frame);
        client.send(&mut service, flags::ACK, &[]);
    }
    assert!(client.received.ends_with(b"web"));
    assert!(!service.is_busy());
}

#[test]
fn a_segment_that_is_lost_is_sent_again() {
    let mut service = service();
    let get = request(&mut service, "/long");
    let mut client = Client::connect(&mut service, 1, 1000, 60_000);
    client.send(&mut service, flags::ACK, &get);
    let lost = service.next_frame().unwrap();
    // The first frame is lost. The guest requests it again after each of the others.
    let mut repeated = 0;
    while let Some(frame) = service.next_frame() {
        repeated += usize::from(frame == lost);
        client.take(&frame);
        client.send(&mut service, flags::ACK, &[]);
        assert!(repeated <= 1);
    }
    assert_eq!(repeated, 1);
    assert!(client.received.ends_with(&[b'x'; 10_000]));
}

#[test]
fn invalid_acknowledgments_do_not_change_the_response() {
    let mut service = service();
    let get = request(&mut service, "/long");
    let mut client = Client::connect(&mut service, 1, 1000, 60_000);
    client.send(&mut service, flags::ACK, &get);
    let mut frame_count = 0;
    while let Some(frame) = service.next_frame() {
        assert!(client.take(&frame));
        client.send(&mut service, flags::ACK, &[]);
        frame_count += 1;
        let valid = client.segment(flags::ACK, &[]);
        // Data that the service has not sent, and an outdated window. The service must not adopt
        // the window of 0 bytes either.
        for acknowledgment in [
            valid.acknowledgment.wrapping_add(50_000),
            client.start.wrapping_add(1),
        ] {
            let invalid = Segment {
                acknowledgment,
                window: 0,
                ..client.segment(flags::ACK, &[])
            };
            service.receive(&guest_frame((1, 80), &invalid), Instant::now());
        }
    }
    assert!(client.received.ends_with(&[b'x'; 10_000]));
    assert!(client.is_ended);
    // No part of the response was sent twice.
    assert!((11..=12).contains(&frame_count), "{frame_count}");
}

#[test]
fn what_belongs_to_no_connection_is_refused() {
    let mut service = service();
    let mut refusal_of = |port, flags| {
        let client = Client {
            port: 5,
            start: 100,
            sent: 0,
            window: 1000,
            received: Vec::new(),
            is_ended: false,
        };
        let frame = guest_frame((5, port), &client.segment(flags, &[]));
        service.receive(&frame, Instant::now());
        let answer = service.next_frame()?;
        let (_, answer) = read_answer(&answer);
        Some((answer.flags, answer.sequence, answer.acknowledgment))
    };
    let refused = flags::RST | flags::ACK;
    assert_eq!(refusal_of(443, flags::SYN), Some((refused, 0, 101)));
    assert_eq!(refusal_of(80, flags::ACK), Some((flags::RST, 101, 0)));
    assert_eq!(refusal_of(80, flags::RST), None);
}

#[test]
fn a_guest_that_ends_or_begins_again_leaves_nothing() {
    let mut service = service();
    let mut client = Client::connect(&mut service, 1, 1460, 60_000);
    client.send(&mut service, flags::FIN | flags::ACK, b"GET /");
    let frame = service.next_frame().unwrap();
    assert!(read_answer(&frame).1.has(flags::RST));
    assert!(!service.is_busy());

    let mut client = Client::connect(&mut service, 1, 1460, 60_000);
    client.send(&mut service, flags::RST, &[]);
    assert!(!service.is_busy());

    // A SYN with a different sequence number opens a new connection on the same port.
    Client::connect(&mut service, 1, 1460, 60_000);
    let client = Client::connect(&mut service, 2, 1460, 60_000);
    let again = Segment {
        sequence: 77,
        ..client.segment(flags::SYN, &[])
    };
    service.receive(&guest_frame((1, 80), &again), Instant::now());
    let frame = service.next_frame().unwrap();
    assert_eq!(read_answer(&frame).1.acknowledgment, 78);
    assert_eq!(service.connections.len(), 2);
}

#[test]
fn a_first_segment_that_comes_twice_gets_the_same_answer() {
    let mut service = service();
    let first = Segment {
        sequence: 5,
        acknowledgment: 0,
        flags: flags::SYN,
        window: 100,
        max_segment_size: None,
        payload: &[],
    };
    let frame = guest_frame((1, 80), &first);
    let mut answer = || {
        service.receive(&frame, Instant::now());
        let answer = service.next_frame().unwrap();
        assert_eq!(service.next_frame(), None);
        answer
    };
    assert_eq!(answer(), answer());
}

#[test]
fn a_late_duplicate_of_the_first_segment_does_not_reset_the_connection() {
    let mut service = service();
    let get = request(&mut service, "/hostname");
    let mut client = Client::connect(&mut service, 1, 1460, 60_000);
    let first = Segment {
        sequence: client.start,
        ..client.segment(flags::SYN, &[])
    };
    let (start, rest) = get.split_at(20);
    client.send(&mut service, flags::ACK, start);
    assert!(client.take(&service.next_frame().unwrap()));
    service.receive(&guest_frame((1, 80), &first), Instant::now());
    let frame = service.next_frame().unwrap();
    let next = client.segment(flags::ACK, &[]).sequence;
    assert_eq!(read_answer(&frame).1.acknowledgment, next);
    client.send(&mut service, flags::ACK, rest);
    assert!(client.read_all(&mut service).ends_with("\r\n\r\nweb"));
}

#[test]
fn a_guest_without_a_segment_size_gets_segments_of_536_bytes() {
    let mut service = service();
    let get = request(&mut service, "/long");
    let first = Segment {
        sequence: 0,
        acknowledgment: 0,
        flags: flags::SYN,
        window: 60_000,
        max_segment_size: None,
        payload: &[],
    };
    service.receive(&guest_frame((1, 80), &first), Instant::now());
    service.next_frame().unwrap();
    let get = Segment {
        sequence: 1,
        acknowledgment: 1,
        flags: flags::ACK,
        payload: &get,
        ..first
    };
    service.receive(&guest_frame((1, 80), &get), Instant::now());
    let frame = service.next_frame().unwrap();
    assert_eq!(read_answer(&frame).1.payload.len(), 536);
}

#[test]
fn a_question_for_the_address_is_answered() {
    let mut service = service();
    service.receive(&guest_question(), Instant::now());
    assert!(service.is_busy());
    let answer = service.next_frame().unwrap();
    assert_eq!(answer[..6], guest_question()[6..12]);
    assert_eq!(answer[28..32], crate::ADDRESS.octets());
    assert!(!service.is_busy());
}

#[test]
fn a_guest_cannot_make_it_keep_more_than_so_much() {
    let mut service = service();
    let get = request(&mut service, "/long");
    for port in 1..100 {
        let mut client = Client::connect(&mut service, port, 1460, 0);
        client.send(&mut service, flags::ACK, &get);
        assert_eq!(service.next_frame().map(|_| ()), Some(()));
    }
    assert_eq!(service.connections.len(), MAX_CONNECTIONS);
    // These frames are never received.
    let first = Client::connect(&mut service, 500, 1460, 0).segment(flags::ACK, &[]);
    for _ in 0..100 {
        service.receive(&guest_frame((501, 81), &first), Instant::now());
    }
    assert_eq!(service.replies.len(), MAX_REPLIES);
}

#[test]
fn a_request_without_an_end_is_answered_at_the_limit() {
    let mut service = service();
    let mut client = Client::connect(&mut service, 1, 1460, 60_000);
    for _ in 0..8 {
        client.send(&mut service, flags::ACK, &[b'A'; 1024]);
    }
    assert!(client.read_all(&mut service).starts_with("HTTP/1.1 431 "));
}

#[test]
fn what_follows_a_refused_request_is_not_a_request() {
    let mut service = service();
    let get = request(&mut service, "/hostname");
    let mut client = Client::connect(&mut service, 1, 1460, 60_000);
    // The body of the first request is itself a valid request.
    let refused = [b"\x16 / HTTP/1.1\r\nContent-Length: 99\r\n\r\n", &get[..]].concat();
    client.send(&mut service, flags::ACK, &refused);
    client.send(&mut service, flags::ACK, &get);
    let answer = client.read_all(&mut service);
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
    assert_eq!(answer.matches("HTTP/1.1 ").count(), 1, "{answer}");
    assert!(!service.is_busy());
}

#[test]
fn a_guest_that_ignores_its_window_gets_one_frame_for_each_of_its_own() {
    let mut service = service();
    let mut client = Client::connect(&mut service, 1, 1460, 60_000);
    for _ in 0..6 {
        client.send(&mut service, flags::ACK, &[b'A'; 1460]);
    }
    // The guest still receives the response: one data segment and one FIN segment.
    for _ in 0..2 {
        client.take(&service.next_frame().unwrap());
    }
    assert!(client.received.starts_with(b"HTTP/1.1 431 "));
    assert!(client.is_ended);
    assert_eq!(service.next_frame(), None);
    // The service has not accepted all data, and repeats its acknowledgment for each segment.
    for _ in 0..100 {
        client.send(&mut service, flags::ACK, &[]);
        assert!(service.next_frame().is_some());
        assert_eq!(service.next_frame(), None);
    }
}

proptest! {
    /// A guest receives the complete response with any segmentation, any window size and any loss,
    /// as long as it acknowledges correctly.
    #[test]
    fn an_answer_arrives_whole(
        segment_size in 0_u16..2000,
        window in 1_u16..5000,
        cuts in prop::collection::vec(1_usize..40, 1..10),
        losses in prop::collection::vec(prop::bool::weighted(0.2), 1..50),
    ) {
        let mut service = service();
        let get = request(&mut service, "/long");
        let mut client = Client::connect(&mut service, 1, segment_size, window);
        let mut rest = &get[..];
        for cut in cuts {
            let (now, later) = rest.split_at(cut.min(rest.len()));
            client.send(&mut service, flags::ACK, now);
            // The frame is duplicated.
            client.sent -= u32::try_from(now.len()).unwrap();
            client.send(&mut service, flags::ACK, now);
            rest = later;
        }
        client.send(&mut service, flags::ACK, rest);
        let mut losses = losses.into_iter();
        let mut rounds = 0;
        while !client.is_ended {
            rounds += 1;
            prop_assert!(rounds < 50_000);
            match service.next_frame() {
                Some(_) if losses.next().unwrap_or(false) => {}
                Some(frame) => {
                    let limit = usize::from(segment_size.clamp(88, 1460)) + 54 + 4;
                    prop_assert!(frame.len() <= limit);
                    client.take(&frame);
                    client.send(&mut service, flags::ACK, &[]);
                }
                // Linux sends keepalive probes with an old sequence number.
                None => {
                    client.sent -= 1;
                    client.send(&mut service, flags::ACK, &[]);
                    client.sent += 1;
                }
            }
        }
        prop_assert!(client.received.ends_with(&[b'x'; 10_000]));
        client.read_all(&mut service);
        prop_assert!(!service.is_busy());
    }
}
