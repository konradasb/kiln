//! The correction of the guest's clocks after the host has slept.
//!
//! The counter of a guest on a Mac stands still while the Mac sleeps, and the guest does not notice
//! the sleep. A short pause gives the guest the same view as a pause during the whole sleep: its
//! counter advances by a limited time, and the guest agent then corrects the wall clock. See
//! decision 0311.

use std::os::fd::BorrowedFd;

use super::{Phase, Vm};
use crate::machine::Parts;

impl Vm {
    /// Returns a file that becomes readable after the host has slept. The caller must then call
    /// [`Self::take_events`]. Returns `None` if the clocks of the guest do not depend on it.
    #[must_use]
    pub fn wake_alarm(&self) -> Option<BorrowedFd<'_>> {
        self.parts()?.wake_alarm()
    }

    /// Advances the clocks of a running guest if the host has slept. The next resume does the same
    /// for a guest that is not running, or that cannot be paused now.
    pub(super) fn catch_up_after_sleep(&mut self) {
        if !self.parts_mut().is_some_and(Parts::has_missed_sleep) {
            return;
        }
        let is_running = matches!(self.phase, Phase::Running(_));
        let has_other_pause = self.has_debugger() || self.has_begun_pause();
        if is_running && !has_other_pause && !self.must_stand_still() {
            log::info!("the host has slept, so the clocks of the guest advance");
            self.with_paused_vcpus(|_| {});
        }
    }
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod tests;
