//! Tests of queues with several limiters.

use std::thread;

use super::*;

fn rate(per_second: u64) -> Rate {
    Rate {
        per_second: per_second.try_into().unwrap(),
        burst: Some(0),
    }
}

/// Returns a limit of this many bytes and operations per second.
fn limit(bandwidth: Option<u64>, operations: Option<u64>) -> RateLimit {
    RateLimit {
        bandwidth: bandwidth.map(rate),
        operations: operations.map(rate),
    }
}

#[test]
fn without_a_limiter_nothing_waits() {
    let limits = RateLimits::default();
    limits.spend(ByteSize::from_gib(1 << 20));
    assert_eq!(limits.paused_until(), None);
}

#[test]
fn the_strictest_rate_counts() {
    let limits = RateLimits::new(limit(Some(1000), Some(1)), None);
    let start = Instant::now();
    limits.spend(ByteSize::from_bytes(100_000));
    let next = limits.paused_until().unwrap() - start;
    assert!((99..101).contains(&next.as_secs()), "{next:?}");
    // One byte takes less than one operation.
    let limits = RateLimits::new(limit(Some(1000), Some(1)), None);
    limits.spend(ByteSize::from_bytes(1));
    let next = limits.paused_until().unwrap() - start;
    assert!(next.as_millis() > 900, "{next:?}");
}

#[test]
fn those_who_share_a_limiter_get_its_rate_together() {
    let shared = Arc::new(RateLimiter::new(limit(None, Some(1000))));
    let start = Instant::now();
    thread::scope(|scope| {
        for own in [None, Some(1_000_000)] {
            let limits = RateLimits::new(limit(None, own), Some(Arc::clone(&shared)));
            scope.spawn(move || {
                for _ in 0..5000 {
                    limits.spend(ByteSize::ZERO);
                }
            });
        }
    });
    let next = RateLimits::new(limit(None, None), Some(shared))
        .paused_until()
        .unwrap()
        - start;
    assert!((9..11).contains(&next.as_secs()), "{next:?}");
}

#[test]
fn the_time_of_a_pause_is_known_to_all_copies() {
    let limits = RateLimits::new(limit(Some(1), None), None);
    let copy = limits.clone();
    limits.spend(ByteSize::from_bytes(100));
    assert_eq!(copy.throttled(), Duration::ZERO);
    assert!(limits.paused_until().is_some());
    let throttled = copy.throttled();
    assert!(throttled > Duration::from_secs(50), "{throttled:?}");
}

#[test]
fn a_limit_can_come_and_go() {
    for new in [limit(None, Some(1)), limit(Some(1), None)] {
        let limits = RateLimits::default();
        let copy = limits.clone();
        limits.own().change(new);
        for _ in 0..100 {
            copy.spend(ByteSize::from_bytes(1));
        }
        assert!(copy.paused_until().is_some());
        limits.own().change(RateLimit::default());
        limits.end_pause();
        assert_eq!(copy.paused_until(), None);
        assert!(copy.throttled() < Duration::from_secs(50));
    }
}
