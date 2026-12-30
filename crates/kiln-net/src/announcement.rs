//! The announcement of the guest's MAC address on the network of the host.
//!
//! A switch learns from the frames of a machine at which port the machine is. After a migration to
//! another host, it forwards the frames for the guest to the old port until the guest sends one. A
//! guest that only waits for requests would be unreachable for that time. The device therefore
//! sends a broadcast frame in the name of the guest: a RARP request, as QEMU and Cloud Hypervisor
//! do. RARP is obsolete, so receivers ignore the content.
//!
//! The IP addresses of the guest keep their MAC address, so the ARP caches of other machines stay
//! correct.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use kiln_event_loop::Progress;
use kiln_units::MacAddress;

use crate::HEADER_SIZE;
use crate::link::LinkQueue;

/// The number of frames. A broadcast frame can be lost, and a switch may not forward frames
/// immediately after a tap device was added.
const ROUNDS: u32 = 5;

/// The time between the first two frames. Each further interval is twice as long as the previous
/// one.
const FIRST_INTERVAL: Duration = Duration::from_millis(50);

/// The size of the virtio header, in bytes.
const HEADER_LENGTH: usize = HEADER_SIZE.as_usize();

/// The minimum size of an Ethernet frame without its checksum, in bytes.
const FRAME_LENGTH: usize = 60;

/// Sends the frames of an announcement, when one is requested.
#[derive(Debug)]
pub(crate) struct Announcer {
    /// Whether an announcement was requested and has not begun.
    is_requested: Arc<AtomicBool>,
    /// The queue of the tap device.
    link: LinkQueue,
    /// The MAC address of the guest.
    mac_address: MacAddress,
    /// The current announcement.
    schedule: Option<Schedule>,
}

/// The remaining frames of an announcement.
#[derive(Clone, Copy, Debug)]
struct Schedule {
    /// The number of remaining frames.
    remaining: u32,
    /// The time of the next frame.
    next: Instant,
    /// The time between the next two frames.
    interval: Duration,
}

impl Announcer {
    /// Returns an announcer for this MAC address, which sends when `is_requested` is set.
    pub(crate) fn new(
        is_requested: Arc<AtomicBool>,
        link: LinkQueue,
        mac_address: MacAddress,
    ) -> Self {
        Self {
            is_requested,
            link,
            mac_address,
            schedule: None,
        }
    }

    /// Sends the next frame if it is due. Returns the time of the following one.
    pub(crate) fn serve(&mut self) -> Progress {
        // This runs at every wakeup of the task, and a load is faster than a swap.
        if self.is_requested.load(Ordering::Relaxed)
            && self.is_requested.swap(false, Ordering::Relaxed)
        {
            self.schedule = Some(Schedule {
                remaining: ROUNDS,
                next: Instant::now(),
                interval: FIRST_INTERVAL,
            });
        }
        let Some(schedule) = self.schedule else {
            return Progress::Waiting;
        };
        let now = Instant::now();
        if now < schedule.next {
            return Progress::Paused(schedule.next);
        }
        let frame = frame(self.mac_address);
        if let Err(error) = rustix::io::write(self.link.file(), &frame) {
            // The next frame may succeed, for example once the tap device is up.
            log::debug!("cannot announce the MAC address of a network: {error}");
        }
        self.schedule = schedule.after(now);
        self.schedule.map_or(Progress::Waiting, |schedule| {
            Progress::Paused(schedule.next)
        })
    }
}

impl Schedule {
    /// Returns the schedule after a frame that was sent at this time, if there are more.
    fn after(self, now: Instant) -> Option<Self> {
        let remaining = self.remaining.checked_sub(1).filter(|&count| count > 0)?;
        Some(Self {
            remaining,
            next: now.checked_add(self.interval)?,
            interval: self.interval.saturating_mul(2),
        })
    }
}

/// Returns a RARP request (RFC 903) of this MAC address for its own IP address, with an empty
/// virtio header in front.
fn frame(mac_address: MacAddress) -> [u8; HEADER_LENGTH + FRAME_LENGTH] {
    let mac_address = mac_address.octets();
    let parts: [&[u8]; 9] = [
        &[0; HEADER_LENGTH],
        // The destination, the source and the protocol of the frame.
        &[0xff; 6],
        &mac_address,
        &[0x80, 0x35],
        // IPv4 addresses of 4 bytes over Ethernet with addresses of 6 bytes, and the operation
        // "request reverse".
        &[0, 1, 8, 0, 6, 4, 0, 3],
        // The sender with an unknown IP address, and the target, which is the sender.
        &mac_address,
        &[0; 4],
        &mac_address,
        &[0; 4],
    ];
    let mut frame = [0; HEADER_LENGTH + FRAME_LENGTH];
    let bytes = parts.into_iter().flatten();
    for (target, byte) in frame.iter_mut().zip(bytes) {
        *target = *byte;
    }
    frame
}

#[cfg(test)]
mod tests {
    use std::iter;

    use super::*;

    #[test]
    fn an_announcement_ends() {
        let now = Instant::now();
        let first = Schedule {
            remaining: ROUNDS,
            next: now,
            interval: FIRST_INTERVAL,
        };
        let frames = iter::successors(Some(first), |schedule| schedule.after(now));
        assert_eq!(frames.count(), 5);
    }
}
