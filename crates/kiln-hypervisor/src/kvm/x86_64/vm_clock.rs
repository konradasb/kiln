//! The paravirtual clock of a VM, and the clocks of the host at the same instant.

use std::time::{Duration, SystemTime};

use kvm_bindings::{KVM_CLOCK_HOST_TSC, KVM_CLOCK_REALTIME, kvm_clock_data};

use crate::ClockReading;

/// Converts a clock reading that KVM has just returned.
///
/// KVM also reports the clocks of the host, if the host uses the TSC as its clock source. Nearly
/// all hosts do so. On other hosts, this function reads the clocks a few microseconds later.
pub(in crate::kvm) fn reading(clock: &kvm_clock_data) -> ClockReading {
    let has = |flag| clock.flags & flag != 0;
    let wall = has(KVM_CLOCK_REALTIME).then(|| Duration::from_nanos(clock.realtime));
    let host_counter = has(KVM_CLOCK_HOST_TSC).then_some(clock.host_tsc);
    ClockReading {
        guest: Duration::from_nanos(clock.clock),
        wall: wall.unwrap_or_else(|| {
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
            // The wall clock of a host is never before 1970.
            now.unwrap_or_default()
        }),
        host_counter: host_counter.unwrap_or_else(host_counter_now),
    }
}

/// Returns the KVM structure that sets a clock to `guest`. With `since`, the clock had this value
/// at that time of the host wall clock, and KVM adds the elapsed time. KVM never sets a value below
/// `guest`, even if the host wall clock is behind `since`.
pub(in crate::kvm) fn to_set(guest: Duration, since: Option<Duration>) -> kvm_clock_data {
    // The range of 64 bits is sufficient for more than 500 years.
    let nanoseconds = |time: Duration| u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
    kvm_clock_data {
        clock: nanoseconds(guest),
        flags: since.map_or(0, |_| KVM_CLOCK_REALTIME),
        realtime: since.map_or(0, nanoseconds),
        ..Default::default()
    }
}

/// Reads the TSC of the host.
#[expect(unsafe_code, reason = "the intrinsic for `rdtsc` is unsafe")]
fn host_counter_now() -> u64 {
    // SAFETY: every x86-64 processor supports the instruction, and Linux allows its use unless the
    // process has disabled it.
    unsafe { std::arch::x86_64::_rdtsc() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_host_clocks_are_read() {
        let told = reading(&kvm_clock_data {
            clock: 5,
            flags: KVM_CLOCK_REALTIME | KVM_CLOCK_HOST_TSC,
            realtime: 6,
            host_tsc: 7,
            ..Default::default()
        });
        assert_eq!(told.guest, Duration::from_nanos(5));
        assert_eq!(told.wall, Duration::from_nanos(6));
        assert_eq!(told.host_counter, 7);
        let read = reading(&kvm_clock_data::default());
        assert!(read.wall > Duration::from_hours(24 * 365 * 50));
        assert!(read.host_counter > 7);
    }

    #[test]
    fn a_clock_advances_only_with_a_reference_time() {
        let [seconds, later] = [1, 2].map(Duration::from_secs);
        let still = to_set(seconds, None);
        assert_eq!((still.clock, still.flags), (1_000_000_000, 0));
        let further = to_set(seconds, Some(later));
        assert_eq!(further.flags, KVM_CLOCK_REALTIME);
        assert_eq!(further.realtime, 2_000_000_000);
    }
}
