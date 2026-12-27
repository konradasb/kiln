//! The clocks of a guest after a restore.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The clocks of a guest after a restore.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SavedClock {
    /// The time since the snapshot has passed, as if the guest had been paused. The wall clock is
    /// correct, and due timers expire at once. On aarch64, at most 10 seconds pass, and the wall
    /// clock is behind by the rest.
    #[default]
    CatchUp,
    /// No time has passed. Timers have the same time left as before, and the wall clock is behind
    /// until something in the guest sets it.
    Continue,
}
