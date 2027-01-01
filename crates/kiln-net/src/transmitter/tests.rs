//! Tests with a datagram socket in place of a tap device.

use std::io::Read;
use std::net::Ipv4Addr;
use std::os::fd::AsFd;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use kiln_dhcp::Lease;
use kiln_packet_filter::{Destination, Surroundings};
use kiln_rate_limit::{Rate, RateLimit};

use super::*;
use crate::frame_stream::FrameStream;
use crate::offered_lease::DhcpScope;
use crate::test_queue::{
    DATA, QUESTION, TestQueue, dhcp_request, dns_question, idle_polling, name_filter,
};

#[test]
fn a_frame_is_sent_whatever_buffers_it_is_in() {
    let (near, far) = UnixDatagram::pair().unwrap();
    far.set_nonblocking(true).unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let mut transmitter = Transmitter::new(active, None, None, Arc::default());
    guest.write(DATA, b"\0\0ader of 12frame");
    guest.add(&[(DATA, 5), (DATA + 5, 12)], &[]);
    guest.add(&[(DATA, 14)], &[]);
    let progress = transmitter.serve(
        &mut LinkAccess::Packets(near.as_fd(), None),
        &RateLimits::default(),
        None,
        &mut idle_polling(),
    );
    assert_eq!(progress.unwrap(), Progress::Waiting);
    assert_eq!(guest.used(), [(0, 0), (2, 0)]);
    let mut frame = [0; 64];
    assert_eq!(far.recv(&mut frame).unwrap(), 17);
    assert_eq!(&frame[..17], b"\0\0ader of 12frame");
    assert_eq!(far.recv(&mut frame).unwrap(), 14);
    let sent = &transmitter.counters.sent;
    assert_eq!((sent.frames.total().count, sent.lost.total()), (2, 0));
}

#[test]
fn a_frame_with_an_invalid_offload_request_is_lost() {
    let (near, far) = UnixDatagram::pair().unwrap();
    far.set_nonblocking(true).unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let mut transmitter = Transmitter::new(active, None, None, Arc::default());
    let mut frame = [0; 72];
    // The checksum of a TCP segment in a frame of 60 bytes.
    frame[0] = 1;
    frame[6..10].copy_from_slice(&[34, 0, 16, 0]);
    guest.write(DATA, &frame);
    frame[8..10].copy_from_slice(&[25, 0]);
    guest.write(DATA + 100, &frame);
    guest.add(&[(DATA, 72)], &[]);
    guest.add(&[(DATA + 100, 72)], &[]);
    let progress = transmitter.serve(
        &mut LinkAccess::Packets(near.as_fd(), None),
        &RateLimits::default(),
        None,
        &mut idle_polling(),
    );
    assert_eq!(progress.unwrap(), Progress::Waiting);
    assert_eq!(guest.used().len(), 2);
    let mut received = [0; 128];
    assert_eq!(far.recv(&mut received).unwrap(), 72);
    assert_eq!(received[8], 16);
    assert!(far.recv(&mut received).is_err());
    let sent = &transmitter.counters.sent;
    assert_eq!((sent.frames.total().count, sent.lost.total()), (1, 1));
}

#[test]
fn the_queue_is_polled_while_frames_arrive_in_time() {
    let (near, _far) = UnixDatagram::pair().unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let mut transmitter = Transmitter::new(active, None, None, Arc::default());
    // The fourth frame that follows the previous one in time enables the polling.
    let mut polling = idle_polling();
    let received = Instant::now();
    (0..4).for_each(|_| polling.record_requests(received));
    let mut serve = || {
        let mut link = LinkAccess::Packets(near.as_fd(), None);
        let limits = RateLimits::default();
        let progress = transmitter.serve(&mut link, &limits, None, &mut polling);
        progress.unwrap()
    };
    guest.add(&[(DATA, 14)], &[]);
    assert_eq!(serve(), Progress::More);
    assert_eq!(guest.used().len(), 1);
    thread::sleep(Duration::from_millis(1));
    assert_eq!(serve(), Progress::Waiting);
}

#[test]
fn a_frame_beyond_the_limit_stays_in_the_queue() {
    let (near, far) = UnixDatagram::pair().unwrap();
    far.set_nonblocking(true).unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let mut transmitter = Transmitter::new(active, None, None, Arc::default());
    for _ in 0..2 {
        guest.add(&[(DATA, 1012)], &[]);
    }
    // The second frame may be sent after about 1000 s, because the header does not count.
    let rate = Rate {
        per_second: 1.try_into().unwrap(),
        burst: Some(0),
    };
    let limits = RateLimits::new(
        RateLimit {
            bandwidth: Some(rate),
            ..RateLimit::default()
        },
        None,
    );
    let progress = transmitter
        .serve(
            &mut LinkAccess::Packets(near.as_fd(), None),
            &limits,
            None,
            &mut idle_polling(),
        )
        .unwrap();
    assert!(matches!(progress, Progress::Paused(_)), "{progress:?}");
    assert_eq!(guest.used(), [(0, 0)]);
    assert_eq!(far.recv(&mut [0; 2048]).unwrap(), 1012);
    assert!(far.recv(&mut [0; 2048]).is_err());
    // Without the limit, the frame is sent.
    transmitter
        .serve(
            &mut LinkAccess::Packets(near.as_fd(), None),
            &RateLimits::default(),
            None,
            &mut idle_polling(),
        )
        .unwrap();
    assert_eq!(guest.used().len(), 1);
    assert_eq!(far.recv(&mut [0; 2048]).unwrap(), 1012);
}

#[test]
fn a_frame_that_cannot_be_sent_is_lost() {
    let (near, far) = UnixDatagram::pair().unwrap();
    drop(far);
    let (mut guest, active) = TestQueue::new(16);
    let mut transmitter = Transmitter::new(active, None, None, Arc::default());
    guest.add(&[(DATA, 64)], &[]);
    // A chain without readable buffers is also returned.
    guest.add(&[], &[(DATA, 64)]);
    let progress = transmitter.serve(
        &mut LinkAccess::Packets(near.as_fd(), None),
        &RateLimits::default(),
        None,
        &mut idle_polling(),
    );
    assert_eq!(progress.unwrap(), Progress::Waiting);
    assert_eq!(guest.used().len(), 2);
    // The empty chain counts neither as sent nor as lost.
    let sent = &transmitter.counters.sent;
    assert_eq!((sent.frames.total().count, sent.lost.total()), (0, 1));
    assert_eq!(transmitter.into_queue().queue.state().unwrap().position, 2);
}

#[test]
fn a_frame_outside_of_ram_breaks_the_device() {
    let (near, _far) = UnixDatagram::pair().unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let mut transmitter = Transmitter::new(active, None, None, Arc::default());
    guest.add(&[(1 << 40, 64)], &[]);
    assert!(
        transmitter
            .serve(
                &mut LinkAccess::Packets(near.as_fd(), None),
                &RateLimits::default(),
                None,
                &mut idle_polling()
            )
            .is_err()
    );
}

#[test]
fn a_frame_that_goes_where_the_guest_may_not_is_refused() {
    let (near, far) = UnixDatagram::pair().unwrap();
    far.set_nonblocking(true).unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let surroundings = Surroundings {
        host: Ipv4Addr::new(198, 18, 0, 6),
        name_server: Ipv4Addr::new(198, 18, 0, 1),
    };
    let allowed = vec!["udp:10.0.0.5:53".parse().unwrap()];
    let filter = Arc::new(PacketFilter::new(surroundings, allowed));
    let mut transmitter = Transmitter::new(active, Some(Arc::clone(&filter)), None, Arc::default());
    let mut frame = vec![0; 100];
    frame[24..27].copy_from_slice(&[8, 0, 0x45]);
    frame[35] = 17;
    frame[42..46].copy_from_slice(&[10, 0, 0, 5]);
    frame[48..50].copy_from_slice(&[0, 53]);
    guest.write(DATA, &frame);
    frame[45] = 6;
    guest.write(DATA + 100, &frame);
    // The headers span several buffers, and the last buffer also contains payload.
    guest.add(&[(DATA, 12), (DATA + 12, 33), (DATA + 45, 55)], &[]);
    guest.add(&[(DATA + 100, 100)], &[]);
    guest.add(&[(DATA, 20)], &[]);
    transmitter
        .serve(
            &mut LinkAccess::Packets(near.as_fd(), None),
            &RateLimits::default(),
            None,
            &mut idle_polling(),
        )
        .unwrap();
    assert_eq!(guest.used().len(), 3);
    let mut received = [0; 128];
    assert_eq!(far.recv(&mut received).unwrap(), 100);
    frame[45] = 5;
    assert_eq!(&received[..100], frame);
    assert!(far.recv(&mut received).is_err());
    assert_eq!(transmitter.counters.sent.refused.total(), 2);

    filter.allow_only(vec![Destination::Everything]);
    guest.add(&[(DATA + 100, 100)], &[]);
    transmitter
        .serve(
            &mut LinkAccess::Packets(near.as_fd(), None),
            &RateLimits::default(),
            None,
            &mut idle_polling(),
        )
        .unwrap();
    assert_eq!(far.recv(&mut received).unwrap(), 100);
}

#[test]
fn only_questions_for_permitted_names_leave() {
    let (near, far) = UnixDatagram::pair().unwrap();
    far.set_nonblocking(true).unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let filter = Arc::new(name_filter());
    let mut transmitter = Transmitter::new(active, Some(Arc::clone(&filter)), None, Arc::default());
    let question = dns_question();
    let mut other = question.clone();
    other[67] = b'b';
    let long = [&question[..], &[0; 1000]].concat();
    guest.write(DATA, &question);
    guest.write(DATA + 100, &other);
    guest.write(DATA + 1000, &long);
    // The name spans two buffers. The last frame has 1000 bytes of padding.
    guest.add(&[(DATA, 69), (DATA + 69, 12)], &[]);
    guest.add(&[(DATA + 100, 81)], &[]);
    guest.add(&[(DATA + 1000, 1081)], &[]);
    transmitter
        .serve(
            &mut LinkAccess::Packets(near.as_fd(), None),
            &RateLimits::default(),
            None,
            &mut idle_polling(),
        )
        .unwrap();
    assert_eq!(guest.used().len(), 3);
    let mut received = [0; 2048];
    assert_eq!(far.recv(&mut received).unwrap(), question.len());
    assert_eq!(received[..question.len()], question);
    assert_eq!(far.recv(&mut received).unwrap(), long.len());
    assert_eq!(received[..long.len()], long);
    assert!(far.recv(&mut received).is_err());
    assert_eq!(transmitter.counters.sent.refused.total(), 1);
    assert!(filter.begin_reception().awaits_response(Instant::now()));
    assert!(filter.has_denial());
}

#[test]
fn questions_for_permitted_names_leave_over_a_stream() {
    let (near, mut far) = UnixStream::pair().unwrap();
    far.set_nonblocking(true).unwrap();
    let stream = FrameStream::new(near).unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let filter = Arc::new(name_filter());
    let mut transmitter = Transmitter::new(active, Some(Arc::clone(&filter)), None, Arc::default());
    let question = dns_question();
    let mut other = question.clone();
    other[67] = b'b';
    let long = [&question[..], &[0; 1000]].concat();
    guest.write(DATA, &question);
    guest.write(DATA + 100, &other);
    guest.write(DATA + 1000, &long);
    guest.add(&[(DATA, 69), (DATA + 69, 12)], &[]);
    guest.add(&[(DATA + 100, 81)], &[]);
    guest.add(&[(DATA + 1000, 1081)], &[]);
    transmitter
        .serve(
            &mut LinkAccess::Stream(stream.access()),
            &RateLimits::default(),
            None,
            &mut idle_polling(),
        )
        .unwrap();
    assert_eq!(guest.used().len(), 3);
    // On the stream, the length of a frame replaces its virtio header.
    let mut expected = Vec::new();
    for frame in [&question, &long] {
        let size = u32::try_from(frame.len() - 12).unwrap();
        expected.extend(size.to_be_bytes());
        expected.extend(&frame[12..]);
    }
    let mut received = [0; 2048];
    let count = far.read(&mut received).unwrap();
    assert_eq!(received[..count], expected);
    let sent = &transmitter.counters.sent;
    assert_eq!((sent.lost.total(), sent.refused.total()), (0, 1));
    assert!(filter.begin_reception().awaits_response(Instant::now()));
}

#[test]
fn what_is_for_the_metadata_service_does_not_leave() {
    let (near, far) = UnixDatagram::pair().unwrap();
    far.set_nonblocking(true).unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let mut transmitter = Transmitter::new(active, None, None, Arc::default());
    let service = Mutex::new(MetadataService::new(Arc::default()));
    guest.write(DATA, &QUESTION);
    guest.add(&[(DATA, 12), (DATA + 12, 42)], &[]);
    // An ARP request for another address, and a frame far beyond the size limit of the service.
    let mut other = QUESTION;
    other[53] = 253;
    guest.write(DATA + 100, &other);
    guest.add(&[(DATA + 100, 54)], &[]);
    guest.add(&[(DATA, 54), (DATA, 60_000)], &[]);
    let progress = transmitter.serve(
        &mut LinkAccess::Packets(near.as_fd(), None),
        &RateLimits::default(),
        Some(&service),
        &mut idle_polling(),
    );
    assert_eq!(progress.unwrap(), Progress::Waiting);
    assert_eq!(guest.used().len(), 3);
    let sent = &transmitter.counters.sent;
    assert_eq!((sent.frames.total().count, sent.lost.total()), (2, 1));
    let mut service = service.lock().unwrap();
    assert_eq!(service.next_frame().unwrap().len(), 42);
    assert_eq!(service.next_frame(), None);
    let mut received = [0; 128];
    assert_eq!(far.recv(&mut received).unwrap(), 54);
    assert_eq!(received[..54], other);
    assert!(far.recv(&mut received).is_err());
}

#[test]
fn the_metadata_service_receives_frames_up_to_its_limit() {
    for (excess, is_lost) in [(0, false), (1, true)] {
        let (near, _far) = UnixDatagram::pair().unwrap();
        let (mut guest, active) = TestQueue::new(16);
        let mut transmitter = Transmitter::new(active, None, None, Arc::default());
        let service = Mutex::new(MetadataService::new(Arc::default()));
        guest.write(DATA, &QUESTION);
        let size = u64::try_from(MAX_QUESTION_SIZE).unwrap() + excess;
        guest.add(&[(DATA, size)], &[]);
        let progress = transmitter.serve(
            &mut LinkAccess::Packets(near.as_fd(), None),
            &RateLimits::default(),
            Some(&service),
            &mut idle_polling(),
        );
        assert_eq!(progress.unwrap(), Progress::Waiting);
        assert_eq!(guest.used().len(), 1);
        let lost = transmitter.counters.sent.lost.total();
        assert_eq!(lost, u64::from(is_lost));
        let reply = service.lock().unwrap().next_frame();
        assert_eq!(reply.is_none(), is_lost);
    }
}

/// The end of the frame is outside of RAM, and therefore fails instead of a wait for memory that is
/// missing after a restore.
#[test]
fn the_metadata_can_change_while_a_frame_is_copied() {
    let (near, _far) = UnixDatagram::pair().unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let mut transmitter = Transmitter::new(active, None, None, Arc::default());
    let service = Arc::new(Mutex::new(MetadataService::new(Arc::default())));
    guest.write(DATA, &QUESTION);
    let head = u64::try_from(HEAD_SIZE).unwrap();
    guest.add(&[(DATA, head), (1 << 40, 64)], &[]);
    let changing = service.lock().unwrap();
    let (sender, results) = channel();
    let served = Arc::clone(&service);
    thread::spawn(move || {
        let progress = transmitter.serve(
            &mut LinkAccess::Packets(near.as_fd(), None),
            &RateLimits::default(),
            Some(&served),
            &mut idle_polling(),
        );
        sender.send(progress.is_err()).unwrap();
    });
    let result = results.recv_timeout(Duration::from_secs(10));
    drop(changing);
    assert_eq!(result, Ok(true));
}

/// Returns a configuration that a card offers in this scope.
fn offered(scope: DhcpScope) -> OfferedLease {
    let lease = Lease {
        address: Ipv4Addr::new(198, 18, 0, 2),
        prefix: 30,
        gateway: Ipv4Addr::new(198, 18, 0, 1),
    };
    OfferedLease { lease, scope }
}

#[test]
fn a_dhcp_request_is_answered_and_does_not_leave() {
    let rules = || Some(Arc::new(name_filter()));
    let without_rules = || {
        let filter = name_filter();
        filter.allow_only(vec![Destination::Everything]);
        Some(Arc::new(filter))
    };
    for (scope, filter, is_answered) in [
        (Some(DhcpScope::Always), rules(), true),
        (Some(DhcpScope::Always), without_rules(), true),
        (Some(DhcpScope::Filtered), rules(), true),
        (Some(DhcpScope::Filtered), without_rules(), false),
        (None, None, false),
    ] {
        let (near, far) = UnixDatagram::pair().unwrap();
        far.set_nonblocking(true).unwrap();
        let (mut guest, active) = TestQueue::new(16);
        let mut transmitter = Transmitter::new(active, filter, scope.map(offered), Arc::default());
        let request = dhcp_request();
        let size = u64::try_from(request.len()).unwrap();
        guest.write(DATA, &request);
        guest.add(&[(DATA, 12), (DATA + 12, size - 12)], &[]);
        let progress = transmitter.serve(
            &mut LinkAccess::Packets(near.as_fd(), None),
            &RateLimits::default(),
            None,
            &mut idle_polling(),
        );
        assert_eq!(progress.unwrap(), Progress::Waiting);
        assert_eq!(guest.used().len(), 1);
        assert_eq!(transmitter.counters.sent.frames.total().count, 1);
        let answer = transmitter.take_answer();
        let size = answer.map(|answer| answer.len());
        assert_eq!(size, is_answered.then_some(342));
        assert_eq!(transmitter.take_answer(), None);
        assert_eq!(far.recv(&mut [0; 512]).is_ok(), !is_answered);
    }
}

#[test]
fn a_frame_without_room_for_a_mac_address_is_no_dhcp_request() {
    let lease = offered(DhcpScope::Always);
    let (near, far) = UnixDatagram::pair().unwrap();
    let (mut guest, active) = TestQueue::new(16);
    let mut transmitter = Transmitter::new(active, None, Some(lease), Arc::default());
    // One byte of the MAC address is missing.
    guest.write(DATA, &[&[0; 12][..], &[0xff; 5]].concat());
    guest.add(&[(DATA, 17)], &[]);
    let progress = transmitter.serve(
        &mut LinkAccess::Packets(near.as_fd(), None),
        &RateLimits::default(),
        None,
        &mut idle_polling(),
    );
    assert_eq!(progress.unwrap(), Progress::Waiting);
    assert_eq!(transmitter.take_answer(), None);
    assert_eq!(far.recv(&mut [0; 64]).unwrap(), 17);
}

#[test]
fn frames_stay_in_the_queue_while_a_stream_is_full() {
    let (near, mut far) = UnixStream::pair().unwrap();
    far.set_nonblocking(true).unwrap();
    let stream = FrameStream::new(near).unwrap();
    let (mut guest, active) = TestQueue::new(64);
    let mut transmitter = Transmitter::new(active, None, None, Arc::default());
    let limits = RateLimits::default();
    let mut serve = || {
        let mut link = LinkAccess::Stream(stream.access());
        transmitter
            .serve(&mut link, &limits, None, &mut idle_polling())
            .unwrap()
    };
    let mut added = 0;
    let mut sent = 0;
    while added == sent {
        guest.add(&[(DATA, 4096), (DATA, 4096), (DATA, 4096)], &[]);
        added += 1;
        assert_eq!(serve(), Progress::Waiting);
        sent += guest.used().len();
        assert!(added < 1000, "the socket takes everything");
    }
    let mut received = 0;
    let mut part = [0; 4096];
    while let Ok(count) = far.read(&mut part) {
        received += count;
        serve();
    }
    assert_eq!(received, added * (3 * 4096 - 12 + 4));
    assert_eq!(sent + guest.used().len(), added);
}
