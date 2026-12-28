//! Traffic counters of a network device.

use std::time::Duration;

use kiln_metrics::{Counter, Traffic, TrafficCounter};

/// The traffic of a network device since its creation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NetworkActivity {
    /// Frames to the guest.
    pub received: FrameActivity,
    /// Frames from the guest.
    pub sent: FrameActivity,
}

/// The traffic of a network device in one direction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FrameActivity {
    /// The transferred frames. An unsegmented packet counts as one frame, although a physical
    /// network carries it as several.
    pub frames: Traffic,
    /// The number of frames that the device dropped. If the guest is too slow, the host drops
    /// further frames before they reach the device.
    pub lost: u64,
    /// The number of frames that the egress filter rejected.
    pub refused: u64,
    /// The total time for which the rate limits paused this direction.
    pub throttled: Duration,
}

/// The counters of both directions of a queue pair. Only the task that serves the pair updates
/// them, and there is at most one such task at a time.
#[derive(Debug, Default)]
pub(crate) struct NetworkCounters {
    /// Frames to the guest.
    pub(crate) received: FrameCounters,
    /// Frames from the guest.
    pub(crate) sent: FrameCounters,
}

/// The counters of one direction.
#[derive(Debug, Default)]
pub(crate) struct FrameCounters {
    /// The transferred frames, without their virtio headers.
    pub(crate) frames: TrafficCounter,
    /// The number of dropped frames.
    pub(crate) lost: Counter,
    /// The number of frames that the egress filter rejected.
    pub(crate) refused: Counter,
}

impl FrameCounters {
    /// Adds the counters to the activity of a direction.
    pub(crate) fn add_to(&self, activity: &mut FrameActivity) {
        activity.frames.include(self.frames.total());
        activity.lost = activity.lost.saturating_add(self.lost.total());
        activity.refused = activity.refused.saturating_add(self.refused.total());
    }
}
