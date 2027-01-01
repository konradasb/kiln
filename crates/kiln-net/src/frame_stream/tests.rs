//! Tests with a peer that splits and delays the stream.

use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_packet_filter::{HEAD_SIZE, QUESTION_SIZE};
use kiln_units::GuestAddress;
use proptest::collection::vec;
use proptest::prelude::*;
use rustix::net::sockopt::set_socket_send_buffer_size;

use super::*;

/// The guest address of the part of a frame that is sent from guest memory.
const PAYLOAD: GuestAddress = GuestAddress::new(0x1_0000);

/// Returns a stream and the socket of its peer.
fn stream() -> (FrameStream, UnixStream) {
    let (near, far) = UnixStream::pair().unwrap();
    // A test may write this much before the stream reads. The default of macOS is 8 KiB.
    set_socket_send_buffer_size(&far, 64 << 10).unwrap();
    (FrameStream::new(near).unwrap(), far)
}

/// Returns a frame with recognizable content, whose sender is always the same.
fn frame(size: usize) -> Vec<u8> {
    let content = (0_u8..=250).cycle().skip(size % 251).take(size);
    let mut frame: Vec<_> = content.collect();
    if let Some(sender) = frame.get_mut(6..12) {
        sender.fill(2);
    }
    frame
}

/// Returns a frame as it is on the stream.
fn encoded(frame: &[u8]) -> Vec<u8> {
    [&to_prefix(frame.len()).unwrap(), frame].concat()
}

/// Returns guest memory that can hold the largest frame.
fn memory() -> GuestMemory {
    let ram = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_mib(1),
    };
    GuestMemory::new(&[ram], Backing::Memfd).unwrap()
}

/// Sends a frame of which only the start is a copy.
fn send(stream: &FrameStream, memory: &GuestMemory, frame: &[u8]) -> io::Result<()> {
    send_with_copy(stream, memory, frame, HEAD_SIZE)
}

/// Sends a frame of which this many bytes are a copy, including the virtio header.
fn send_with_copy(
    stream: &FrameStream,
    memory: &GuestMemory,
    frame: &[u8],
    copied: usize,
) -> io::Result<()> {
    let mut packet = [&[0xff; HEADER_SIZE], frame].concat();
    let (start, rest) = packet.split_at_mut(copied.min(HEADER_SIZE + frame.len()));
    memory.write_bytes(PAYLOAD, rest).unwrap();
    let mut buffers = IoBuffers::new(memory.clone());
    let (front, back) = rest.split_at(rest.len() / 3);
    let mut address = PAYLOAD;
    for part in [front, back] {
        let size = ByteSize::from_usize(part.len());
        buffers.push(address, size).unwrap();
        address = address.checked_add(size).unwrap();
    }
    stream.access().send(start, &mut buffers)
}

/// Checks that the stream has no frame now, and returns why.
fn refusal(stream: &FrameStream) -> io::ErrorKind {
    stream.access().next_frame().unwrap_err().kind()
}

proptest! {
    #[test]
    fn frames_arrive_whole_however_the_stream_is_split(
        sizes in vec(prop_oneof![14_usize..200, 14_usize..=MAX_FRAME_SIZE], 1..8),
        cuts in vec(1_usize..40_000, 1..8),
    ) {
        let (stream, mut far) = stream();
        let sent: Vec<_> = sizes.iter().map(|size| frame(*size)).collect();
        let bytes: Vec<_> = sent.iter().flat_map(|frame| encoded(frame)).collect();
        let mut rest = &bytes[..];
        let mut received = Vec::new();
        for cut in cuts.iter().cycle() {
            let (part, others) = rest.split_at(rest.len().min(*cut));
            far.write_all(part).unwrap();
            rest = others;
            let mut access = stream.access();
            while let Ok(packet) = access.next_frame() {
                let (header, frame) = packet.split_at(HEADER_SIZE);
                prop_assert_eq!(header, [0; HEADER_SIZE]);
                received.push(frame.to_vec());
            }
            if rest.is_empty() {
                break;
            }
        }
        prop_assert!(received == sent);
        prop_assert_eq!(refusal(&stream), io::ErrorKind::WouldBlock);
    }
}

#[test]
fn a_slow_peer_gets_whole_frames() {
    let (stream, mut far) = stream();
    far.set_nonblocking(true).unwrap();
    let memory = memory();
    let mut expected = Vec::new();
    let mut received = Vec::new();
    let mut waits = 0;
    let mut part = vec![0; 7_001];
    for size in (14..MAX_FRAME_SIZE).step_by(997) {
        while !stream.access().flush() {
            waits += 1;
            let count = far.read(&mut part).unwrap();
            received.extend_from_slice(&part[..count]);
        }
        send(&stream, &memory, &frame(size)).unwrap();
        // The kept part of the frame does not depend on guest memory.
        memory
            .write_bytes(PAYLOAD, &vec![0; MAX_FRAME_SIZE])
            .unwrap();
        expected.extend(encoded(&frame(size)));
    }
    while received.len() < expected.len() {
        stream.access().flush();
        let count = far.read(&mut part).unwrap();
        received.extend_from_slice(&part[..count]);
    }
    assert!(waits > 0);
    assert!(received == expected);
}

#[test]
fn an_announcement_is_an_arp_request() {
    let (stream, mut far) = stream();
    let guest = MacAddress::new([2, 0, 0, 0, 0, 1]).unwrap();
    stream.announce(guest, Ipv4Addr::new(10, 0, 0, 2)).unwrap();
    let mut received = [0; PREFIX_SIZE + 42];
    far.read_exact(&mut received).unwrap();
    let expected = [
        255, 255, 255, 255, 255, 255, 2, 0, 0, 0, 0, 1, 8, 6, 0, 1, 8, 0, 6, 4, 0, 1, 2, 0, 0, 0,
        0, 1, 10, 0, 0, 2, 0, 0, 0, 0, 0, 0, 10, 0, 0, 2,
    ];
    assert_eq!(received[..], encoded(&expected));
}

/// Returns an ARP response of a station with this address.
fn answer(sender: Ipv4Addr) -> Vec<u8> {
    let packet = [8, 6, 0, 1, 8, 0, 6, 4, 0, 2];
    [&[7; 12][..], &packet, &[7; 6], &sender.octets(), &[0; 10]].concat()
}

#[test]
fn frames_after_the_answer_of_the_peer_stay_in_the_socket() {
    let peer = Ipv4Addr::new(10, 0, 0, 1);
    let (stream, mut far) = stream();
    let next = encoded(&frame(60));
    let (first, second) = next.split_at(20);
    far.write_all(&[&encoded(&answer(peer))[..], first].concat())
        .unwrap();
    stream.wait_for_peer(peer, Duration::from_secs(5)).unwrap();
    // Another process continues with the socket.
    let passed = FrameStream::new(OwnedFd::from(stream).into()).unwrap();
    far.write_all(second).unwrap();
    assert_eq!(
        passed.access().next_frame().unwrap()[HEADER_SIZE..],
        frame(60)
    );
}

#[test]
fn a_peer_is_ready_when_it_answers_for_its_own_address() {
    let peer = Ipv4Addr::new(10, 0, 0, 1);
    let (stream, mut far) = stream();
    far.write_all(&encoded(&answer(Ipv4Addr::new(10, 0, 0, 9))))
        .unwrap();
    let timeout = Duration::from_millis(20);
    let error = stream.wait_for_peer(peer, timeout).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);

    let (stream, mut far) = self::stream();
    for frame in [frame(60), answer(peer), frame(70)] {
        far.write_all(&encoded(&frame)).unwrap();
    }
    stream.wait_for_peer(peer, Duration::from_secs(5)).unwrap();
    // The socket no longer blocks, and later frames remain.
    assert_eq!(
        stream.access().next_frame().unwrap()[HEADER_SIZE..],
        frame(70)
    );
    assert_eq!(refusal(&stream), io::ErrorKind::WouldBlock);
    drop(far);
    assert!(stream.wait_for_peer(peer, timeout).is_err());
}

#[test]
fn a_frame_is_sent_whatever_part_of_it_is_a_copy() {
    let (stream, mut far) = stream();
    let memory = memory();
    let sent = frame(QUESTION_SIZE);
    for copied in [SENDER.end, HEAD_SIZE, HEAD_SIZE + 1, QUESTION_SIZE] {
        send_with_copy(&stream, &memory, &sent, copied).unwrap();
        let mut received = vec![0; PREFIX_SIZE + sent.len()];
        far.read_exact(&mut received).unwrap();
        assert!(received == encoded(&sent), "{copied}");
    }
    // The start lacks a part of the virtio header or of the MAC addresses.
    for copied in [0, HEADROOM, HEADER_SIZE - 1, SENDER.end - 1] {
        let error = send_with_copy(&stream, &memory, &sent, copied).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}

#[test]
fn a_guest_sends_from_a_limited_number_of_mac_addresses() {
    let (stream, mut far) = stream();
    let memory = memory();
    let from = |sender: usize| {
        let mut frame = frame(60);
        frame[6..12].copy_from_slice(&sender.to_le_bytes()[..6]);
        frame
    };
    let mut deliver = |sender| {
        send(&stream, &memory, &from(sender))?;
        let mut received = vec![0; PREFIX_SIZE + 60];
        far.read_exact(&mut received)?;
        assert_eq!(received, encoded(&from(sender)));
        io::Result::Ok(())
    };
    for sender in 0..MAX_SENDERS {
        deliver(sender).unwrap();
    }
    deliver(MAX_SENDERS).unwrap_err();
    // The known addresses still work.
    deliver(0).unwrap();
    deliver(MAX_SENDERS - 1).unwrap();
}

#[test]
fn a_frame_of_invalid_size_is_not_sent() {
    let (stream, mut far) = stream();
    let memory = memory();
    for size in [0, 13, MAX_FRAME_SIZE + 1] {
        let error = send(&stream, &memory, &frame(size)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
    // The connection still works.
    send(&stream, &memory, &frame(14)).unwrap();
    let mut received = [0; PREFIX_SIZE + 14];
    far.read_exact(&mut received).unwrap();
    assert_eq!(received[..], encoded(&frame(14)));
}

#[test]
fn an_invalid_length_closes_the_connection() {
    for prefix in [0, 13, MAX_FRAME_SIZE + 1]
        .into_iter()
        .filter_map(to_prefix)
    {
        let (stream, mut far) = stream();
        far.write_all(&prefix).unwrap();
        assert_eq!(refusal(&stream), io::ErrorKind::InvalidData);
        let error = send(&stream, &memory(), &frame(60)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotConnected);
    }
}

#[test]
fn a_closed_stream_loses_frames_without_blocking_the_queue() {
    let (stream, far) = stream();
    drop(far);
    assert_eq!(refusal(&stream), io::ErrorKind::UnexpectedEof);
    assert_eq!(refusal(&stream), io::ErrorKind::NotConnected);
    assert!(send(&stream, &memory(), &frame(60)).is_err());
    assert!(stream.access().flush());
}

#[test]
fn a_connection_closes_when_the_peer_ends_during_a_transfer() {
    let memory = memory();
    // The peer ends before the device sends.
    let (stream, far) = stream();
    drop(far);
    let error = send(&stream, &memory, &frame(60)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(refusal(&stream), io::ErrorKind::NotConnected);
    // The peer ends without reading what the device has sent.
    let (stream, far) = self::stream();
    send(&stream, &memory, &frame(60)).unwrap();
    drop(far);
    // Only Linux reports the loss of the unread data.
    let ends = [io::ErrorKind::ConnectionReset, io::ErrorKind::UnexpectedEof];
    assert!(ends.contains(&refusal(&stream)));
    assert_eq!(refusal(&stream), io::ErrorKind::NotConnected);
    // The peer ends while the device keeps the rest of a frame.
    let (stream, far) = self::stream();
    while stream.access().flush() {
        send(&stream, &memory, &frame(MAX_FRAME_SIZE)).unwrap();
    }
    let error = send(&stream, &memory, &frame(60)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    drop(far);
    assert!(stream.access().flush());
    assert_eq!(refusal(&stream), io::ErrorKind::NotConnected);
}
