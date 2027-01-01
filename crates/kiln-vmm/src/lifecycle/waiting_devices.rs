//! Further attempts to start the devices for which the host lacked a resource.
//!
//! After a pause, a snapshot or a fork, each virtio device starts a new session, which needs files
//! and memory of the host. If the host has none, the device waits. The guest runs, and its requests
//! to the device wait too. See decision 0272.

use std::time::{Duration, Instant};

use super::Vm;
use crate::machine::Parts;

/// The time between two attempts. An attempt takes some microseconds for each waiting device.
const INTERVAL: Duration = Duration::from_secs(1);

impl Vm {
    /// Returns the time until the next attempt, or `None` if no device waits.
    pub(super) fn time_to_device_start(&self) -> Option<Duration> {
        let parts = self
            .active_parts()
            .filter(|parts| parts.has_waiting_devices());
        parts.map(|_| INTERVAL.saturating_sub(self.devices_started.elapsed()))
    }

    /// Starts the waiting devices if it is time to do so.
    pub(super) fn start_waiting_devices(&mut self) {
        if self.time_to_device_start() == Some(Duration::ZERO) {
            self.devices_started = Instant::now();
            self.active_parts().map(Parts::start_waiting_devices);
        }
    }
}
