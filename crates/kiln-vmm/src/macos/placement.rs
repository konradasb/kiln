//! The absence of a choice of the CPU for a thread. macOS has no call for it.
#![expect(clippy::unused_self, reason = "Linux needs the value")]

/// The restriction of a thread to one CPU, which has no effect on this system.
#[derive(Debug, Default)]
pub(crate) struct Placement(());

impl Placement {
    /// Does nothing.
    pub(crate) fn of_this_thread(&self) {}

    /// Does nothing.
    pub(crate) fn keep_here(&self) {}

    /// Does nothing.
    pub(crate) fn release(&self) {}
}
