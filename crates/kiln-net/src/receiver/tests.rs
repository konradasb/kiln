//! Tests with a datagram socket in place of a tap device.

use std::os::fd::AsFd;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_rate_limit::{Rate, RateLimit};
use proptest::prelude::*;

use super::*;
use crate::test_queue::{
    DATA, QUESTION, TestQueue, dns_question, dns_response, idle_polling, name_filter,
};

/// Returns a frame of this size. Its bytes depend on their position. The device overwrites the
/// number of chains.
fn frame(size: usize) -> Vec<u8> {
    let bytes = (0..=250).cycle().take(size);
    bytes.collect()
}

/// Returns a limit of this many bytes per second, with the minimum burst.
fn limits(bytes: u64) -> RateLimits {
    let rate = Rate {
        per_second: bytes.try_into().unwrap(),
        burst: Some(0),
    };
    RateLimits::new(
        RateLimit {
            bandwidth: Some(rate),
            ..RateLimit::default()
        },
        None,
    )
}

struct Setup {
    guest: TestQueue,
    receiver: Receiver,
    near: UnixDatagram,
    far: UnixDatagram,
}

impl Setup {
    fn new(layout: FrameLayout) -> Self {
        Self::with_filter(layout, None)
    }

    fn with_filter(layout: FrameLayout, filter: Option<Arc<PacketFilter>>) -> Self {
        Self::with_queue(64, layout, filter)
    }

    fn with_queue(size: u16, layout: FrameLayout, filter: Option<Arc<PacketFilter>>) -> Self {
        let (guest, active) = TestQueue::new(size);
        let (near, far) = UnixDatagram::pair().unwrap();
        near.set_nonblocking(true).unwrap();
        Self {
            guest,
            receiver: Receiver::new(active, layout, filter, Arc::default()),
            near,
            far,
        }
    }

    /// Adds chains of one buffer each. The buffers are 4 KiB apart.
    fn add_chains(&mut self, first: u64, count: u64, size: u64) {
        for index in first..first + count {
            self.guest.add(&[], &[(DATA + index * 0x1000, size)]);
        }
    }

    fn serve(&mut self) -> bool {
        let progress = self.receiver.serve(
            &mut LinkAccess::Packets(self.near.as_fd(), None),
            &RateLimits::default(),
            None,
            &mut idle_polling(),
        );
        progress.unwrap() == Progress::More
    }

    /// Returns the number of received frames, their total size without virtio headers, and the
    /// number of lost frames.
    fn counted(&self) -> (u64, u64, u64) {
        let counters = &self.receiver.counters.received;
        let frames = counters.frames.total();
        (frames.count, frames.size.as_u64(), counters.lost.total())
    }

    fn position(self) -> u16 {
        self.receiver.into_queue().queue.state().unwrap().position
    }
}

/// The link does not announce the frames after the failed read again.
#[test]
fn a_failed_read_does_not_delay_the_next_frames() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.add_chains(0, 2, 0x1000);
    setup.far.send(&frame(60)).unwrap();
    // A socket reports one error if its peer disconnects without having read everything.
    setup.near.send(&[0]).unwrap();
    let name = format!("kiln-net-{}", std::process::id());
    let address = SocketAddr::from_abstract_name(name).unwrap();
    let _other = UnixDatagram::bind_addr(&address).unwrap();
    setup.far.connect_addr(&address).unwrap();
    assert!(!setup.serve());
    assert_eq!(setup.guest.used(), [(0, 60)]);
}

#[test]
fn a_large_frame_is_spread_over_chains() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.add_chains(0, 32, 0x1000);
    let sent = frame(0x2100);
    setup.far.send(&sent).unwrap();
    setup.far.send(&sent[..60]).unwrap();
    assert!(!setup.serve());
    let used = setup.guest.used();
    let written: Vec<_> = used.iter().map(|(_, written)| *written).collect();
    assert_eq!(written, [0x1000, 0x1000, 0x100, 60]);
    let received = setup.guest.read(DATA, sent.len());
    assert_eq!(received[10..12], [3, 0]);
    assert_eq!(received[..10], sent[..10]);
    assert_eq!(received[12..], sent[12..]);
    assert_eq!(setup.guest.read(DATA + 0x3000 + 10, 2), [1, 0]);
    // The chains that were prepared and not used are back in the queue.
    assert_eq!(setup.position(), 4);
}

#[test]
fn the_largest_frame_is_complete() {
    // A packet of 64 KiB with the headers of virtio and Ethernet, and a VLAN tag.
    let sent = frame(65_536 + 12 + 18);
    for prepared in [1, 17] {
        let mut setup = Setup::new(FrameLayout::ManyChains);
        setup.add_chains(0, prepared, 0x1000);
        setup.far.send(&sent).unwrap();
        assert!(!setup.serve());
        // The rest waits in the buffer of the device if there are too few chains.
        setup.add_chains(prepared, 17 - prepared, 0x1000);
        assert!(!setup.serve());
        assert_eq!(setup.guest.used().len(), 17);
        let received = setup.guest.read(DATA, sent.len());
        assert_eq!(received[10..12], [17, 0]);
        assert!(received[12..] == sent[12..]);
        assert_eq!(setup.counted().2, 0);
    }
}

#[test]
fn a_large_frame_after_many_small_ones_is_complete() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.add_chains(0, 32, 0x1000);
    let small = u64::from(MANY_SMALL_FRAMES);
    for _ in 0..small {
        setup.far.send(&frame(60)).unwrap();
    }
    let large = frame(0x2100);
    setup.far.send(&large).unwrap();
    setup.far.send(&large[..60]).unwrap();
    assert!(!setup.serve());
    let used = setup.guest.used();
    let written: Vec<_> = used.iter().map(|(_, written)| *written).collect();
    assert_eq!(written[16..], [0x1000, 0x1000, 0x100, 60]);
    let received = setup.guest.read(DATA + small * 0x1000, large.len());
    assert_eq!(received[10..12], [3, 0]);
    assert_eq!(received[12..], large[12..]);
    assert_eq!(setup.counted().2, 0);
    assert_eq!(setup.position(), 20);
}

#[test]
fn many_chains_are_published_within_a_pass() {
    let mut setup = Setup::with_queue(128, FrameLayout::ManyChains, None);
    setup.add_chains(0, 128, 0x200);
    setup.receiver.prepare_chains().unwrap();
    let chains = |count: usize| ByteSize::from_usize(count * 0x200);
    setup.receiver.deliver(chains(95)).unwrap();
    assert_eq!(setup.guest.used(), []);
    setup.receiver.deliver(chains(1)).unwrap();
    assert_eq!(setup.guest.used().len(), 96);
}

#[test]
fn a_frame_beyond_the_limit_stays_with_the_host() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.add_chains(0, 4, 0x1000);
    for _ in 0..2 {
        setup.far.send(&frame(1012)).unwrap();
    }
    // The virtio header does not count towards the limit.
    let limits = limits(10);
    let started = Instant::now();
    let progress = setup
        .receiver
        .serve(
            &mut LinkAccess::Packets(setup.near.as_fd(), None),
            &limits,
            None,
            &mut idle_polling(),
        )
        .unwrap();
    let Progress::Paused(end) = progress else {
        panic!("{progress:?}");
    };
    assert_eq!(setup.guest.used(), [(0, 1012)]);
    // The 1000 bytes take 100 s, minus the minimum burst. The frame was received between these
    // times.
    assert!(end - started > Duration::from_secs(99));
    assert!(end.saturating_duration_since(Instant::now()) < Duration::from_secs(101));
    limits.own().change(RateLimit::default());
    setup
        .receiver
        .serve(
            &mut LinkAccess::Packets(setup.near.as_fd(), None),
            &limits,
            None,
            &mut idle_polling(),
        )
        .unwrap();
    assert_eq!(setup.guest.used(), [(1, 1012)]);
}

#[test]
fn a_frame_waits_for_more_chains() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.add_chains(0, 2, 0x100);
    let sent = frame(0x500);
    setup.far.send(&sent).unwrap();
    assert!(!setup.serve());
    assert_eq!(setup.guest.used(), []);
    // One more chain is not enough.
    setup.add_chains(2, 1, 0x100);
    assert!(!setup.serve());
    assert_eq!(setup.guest.used(), []);
    setup
        .guest
        .add(&[], &[(DATA + 0x3000, 1), (DATA + 0x3001, 0x7ff)]);
    assert!(!setup.serve());
    assert_eq!(setup.guest.used().len(), 4);
    let parts = [
        setup.guest.read(DATA, 0x100),
        setup.guest.read(DATA + 0x1000, 0x100),
        setup.guest.read(DATA + 0x2000, 0x100),
        setup.guest.read(DATA + 0x3000, 0x200),
    ];
    let received = parts.concat();
    assert_eq!(received[10..12], [4, 0]);
    assert_eq!(received[12..], sent[12..]);
    assert_eq!(setup.position(), 4);
}

#[test]
fn a_frame_that_the_whole_queue_has_no_room_for_is_lost() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.add_chains(0, 60, 16);
    setup.far.send(&frame(2000)).unwrap();
    setup.far.send(&frame(64)).unwrap();
    assert!(!setup.serve());
    assert_eq!(setup.guest.used(), []);
    setup.add_chains(60, 4, 16);
    assert!(!setup.serve());
    assert_eq!(setup.guest.used().len(), 4);
    assert_eq!(setup.guest.read(DATA + 0x1000, 16), frame(32)[16..]);
    assert_eq!(setup.counted(), (1, 52, 1));
}

#[test]
fn a_frame_can_fill_the_whole_queue_exactly() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.add_chains(0, 64, 16);
    // The link then gets only the first chain.
    let small = u64::from(MANY_SMALL_FRAMES);
    for _ in 0..small {
        setup.far.send(&frame(16)).unwrap();
    }
    assert!(!setup.serve());
    assert_eq!(setup.guest.used().len(), 16);
    setup.add_chains(64, small, 16);
    setup.far.send(&frame(64 * 16)).unwrap();
    assert!(!setup.serve());
    assert_eq!(setup.guest.used().len(), 64);
    let last = setup.guest.read(DATA + 79 * 0x1000, 16);
    assert_eq!(last, frame(64 * 16)[63 * 16..]);
    assert_eq!(setup.counted(), (small + 1, small * 4 + 64 * 16 - 12, 0));
}

#[test]
fn frames_after_the_kernel_use_only_the_chains_that_it_left() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.add_chains(0, 2, 0x1000);
    // This prepares both chains.
    assert!(!setup.serve());
    setup.receiver.rest().unwrap();
    setup.receiver.continue_at(1);
    let sent = frame(100);
    setup.far.send(&sent).unwrap();
    assert!(!setup.serve());
    assert_eq!(setup.guest.used().last(), Some(&(1, 100)));
    assert_eq!(setup.guest.read(DATA + 0x1000 + 12, 88), sent[12..]);
    // The guest may already use the first buffer for something else.
    assert_eq!(setup.guest.read(DATA, 100), [0; 100]);
}

#[test]
fn no_frame_is_read_without_a_chain() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.far.send(&frame(100)).unwrap();
    assert!(!setup.serve());
    setup.add_chains(0, 1, 0x1000);
    assert!(!setup.serve());
    assert_eq!(setup.guest.used().len(), 1);
}

#[test]
fn a_frame_that_must_fit_into_one_chain_and_does_not_is_lost() {
    let mut setup = Setup::new(FrameLayout::OneChain);
    setup.add_chains(0, 4, 1526);
    setup.far.send(&frame(1527)).unwrap();
    setup.far.send(&frame(1526)).unwrap();
    assert!(!setup.serve());
    let used = setup.guest.used();
    assert_eq!(used.len(), 1);
    assert_eq!(used[0].1, 1526);
    assert_eq!(setup.guest.read(DATA + 10, 2), [1, 0]);
    assert_eq!(setup.guest.read(DATA + 12, 1514), frame(1526)[12..]);
    assert_eq!(setup.counted(), (1, 1514, 1));
    assert_eq!(setup.position(), 1);
}

#[test]
fn a_chain_without_room_for_a_header_breaks_the_device() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.add_chains(0, 1, 12);
    setup.add_chains(1, 1, 0x1000);
    setup.far.send(&frame(100)).unwrap();
    assert!(!setup.serve());
    assert_eq!(setup.guest.used(), [(0, 12), (1, 88)]);

    let mut setup = Setup::new(FrameLayout::ManyChains);
    setup.add_chains(0, 1, 11);
    assert!(
        setup
            .receiver
            .serve(
                &mut LinkAccess::Packets(setup.near.as_fd(), None),
                &RateLimits::default(),
                None,
                &mut idle_polling()
            )
            .is_err()
    );
}

proptest! {
    /// All frames arrive complete and in order, whatever the sizes of the chains and the time at
    /// which they are added.
    #[test]
    fn frames_arrive_as_they_were_sent(
        frames in prop::collection::vec(14..5000_usize, 1..12),
        chains in prop::collection::vec((12..3000_u64, 0..3000_u64, any::<bool>()), 1..40),
    ) {
        let mut setup = Setup::new(FrameLayout::ManyChains);
        for size in &frames {
            setup.far.send(&frame(*size))?;
        }
        let mut added = Vec::new();
        let mut used = Vec::new();
        for (index, (first, second, is_served)) in (0..).zip(chains) {
            let start = DATA + index * 0x2000;
            let buffers = [(start, first), (start + 0x1000, second)];
            setup.guest.add(&[], &buffers);
            added.push(buffers);
            if is_served {
                while setup.serve() {}
                used.extend(setup.guest.used());
            }
        }
        let mut sizes = frames.iter();
        let mut chains = used.iter().zip(&added);
        while let Some((first, buffers)) = chains.next() {
            let read = |written: u32, buffers: &[(u64, u64); 2]| {
                let mut bytes = Vec::new();
                for (address, size) in buffers {
                    bytes.extend(setup.guest.read(*address, usize::try_from(*size).unwrap()));
                }
                bytes.truncate(usize::try_from(written).unwrap());
                bytes
            };
            let mut received = read(first.1, buffers);
            let count = u16::from_le_bytes([received[10], received[11]]);
            for _ in 1..count {
                let (next, buffers) = chains.next().unwrap();
                received.extend(read(next.1, buffers));
            }
            let sent = frame(*sizes.next().unwrap());
            prop_assert_eq!(received.len(), sent.len());
            prop_assert_eq!(&received[12..], &sent[12..]);
        }
        prop_assert_eq!(usize::from(setup.position()), used.len());
    }
}

/// Returns a metadata service with a pending reply.
fn busy_service() -> Mutex<MetadataService> {
    let mut service = MetadataService::new(Arc::default());
    service.receive(&QUESTION[12..], Instant::now());
    Mutex::new(service)
}

#[test]
fn an_answer_of_the_metadata_service_goes_before_all_others() {
    let mut setup = Setup::new(FrameLayout::ManyChains);
    let service = busy_service();
    let serve = |setup: &mut Setup| {
        // The guest has used up its limit for received frames.
        let limits = limits(1);
        limits.spend(ByteSize::from_kib(1));
        let progress = setup.receiver.serve(
            &mut LinkAccess::Packets(setup.near.as_fd(), None),
            &limits,
            Some(&service),
            &mut idle_polling(),
        );
        progress.unwrap()
    };
    setup.far.send(&frame(100)).unwrap();
    // The reply waits for chains, which are small here.
    assert_eq!(serve(&mut setup), Progress::Waiting);
    setup.add_chains(0, 3, 30);
    assert!(matches!(serve(&mut setup), Progress::Paused(_)));
    assert_eq!(setup.guest.used(), [(0, 30), (1, 24)]);
    let answer = [
        setup.guest.read(DATA, 30),
        setup.guest.read(DATA + 0x1000, 24),
    ]
    .concat();
    let header = [[0; 10].as_slice(), &[2, 0]].concat();
    assert_eq!(answer[..12], header);
    // The frame is an ARP reply for the address of the metadata service.
    assert_eq!(answer[32..34], [0, 2]);
    assert_eq!(answer[40..44], [169, 254, 169, 254]);
}

#[test]
fn a_reply_of_the_metadata_service_survives_a_pause_without_chains() {
    let mut service = MetadataService::new(Arc::default());
    service.receive(&QUESTION[12..], Instant::now());
    let service = Mutex::new(service);
    let mut setup = Setup::new(FrameLayout::ManyChains);
    let serve = |setup: &mut Setup| {
        let progress = setup.receiver.serve(
            &mut LinkAccess::Packets(setup.near.as_fd(), None),
            &RateLimits::default(),
            Some(&service),
            &mut idle_polling(),
        );
        progress.unwrap()
    };
    assert_eq!(serve(&mut setup), Progress::Waiting);

    // The pause ends the receiver, and the next one gets its queue.
    let active = setup.receiver.into_queue();
    setup.receiver = Receiver::new(active, FrameLayout::ManyChains, None, Arc::default());
    setup.add_chains(0, 1, 0x1000);
    assert_eq!(serve(&mut setup), Progress::Waiting);
    assert_eq!(setup.guest.used(), [(0, 54)]);
}

#[test]
fn the_filter_reads_a_response_before_the_guest_can_change_it() {
    let filter = Arc::new(name_filter());
    let mut setup = Setup::with_filter(FrameLayout::ManyChains, Some(Arc::clone(&filter)));
    let now = Instant::now();
    assert!(
        filter
            .rules()
            .unwrap()
            .permit_question(&dns_question(), now)
    );
    // Other frames arrive as usual while a response is expected, also in several chains.
    let other = frame(3000);
    setup.far.send(&other).unwrap();
    let response = dns_response();
    setup.far.send(&response).unwrap();
    setup.add_chains(0, 2, 1024);
    assert!(!setup.serve());
    assert_eq!(setup.guest.used(), []);
    setup.add_chains(2, 2, 1024);
    assert!(!setup.serve());
    assert_eq!(
        setup.guest.used(),
        [(0, 1024), (1, 1024), (2, 952), (3, 97)]
    );
    assert_eq!(setup.guest.read(DATA + 12, 1012), other[12..1024]);
    assert_eq!(setup.guest.read(DATA + 0x1000, 1024), other[1024..2048]);
    assert_eq!(setup.guest.read(DATA + 0x3000 + 12, 85), response[12..]);
    assert_eq!(setup.counted(), (2, 2988 + 85, 0));
    assert_eq!(filter.resolved().len(), 1);
    assert!(!filter.begin_reception().awaits_response(now));
}

#[test]
fn a_frame_beyond_the_maximum_is_lost_while_a_response_is_expected() {
    let filter = Arc::new(name_filter());
    let mut setup = Setup::with_filter(FrameLayout::ManyChains, Some(Arc::clone(&filter)));
    let now = Instant::now();
    let rules = filter.rules().unwrap();
    assert!(rules.permit_question(&dns_question(), now));
    drop(rules);
    setup.add_chains(0, 20, 0x1000);
    setup.far.send(&frame(MAX_FRAME_SIZE + 1)).unwrap();
    setup.far.send(&frame(100)).unwrap();
    assert!(!setup.serve());
    assert_eq!(setup.guest.used(), [(0, 100)]);
    assert_eq!(setup.counted(), (1, 88, 1));
}

#[test]
fn a_denied_question_is_answered() {
    let filter = Arc::new(name_filter());
    let mut setup = Setup::with_filter(FrameLayout::OneChain, Some(Arc::clone(&filter)));
    filter.allow_only(vec!["other.example".parse().unwrap()]);
    let now = Instant::now();
    assert!(
        !filter
            .rules()
            .unwrap()
            .permit_question(&dns_question(), now)
    );
    assert!(!setup.serve());
    setup.add_chains(0, 1, 1024);
    assert!(!setup.serve());
    assert_eq!(setup.guest.used(), [(0, 81)]);
    // The response code for a name that does not exist.
    assert_eq!(setup.guest.read(DATA + 12 + 42, 4), [0, 7, 0x81, 0x83]);
}
