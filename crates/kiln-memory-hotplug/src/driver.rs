//! The active driver, as the receiver of notifications.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_virtio::DriverSignal;

/// The signal of the active driver, if there is one.
#[derive(Debug, Default)]
pub(crate) struct Driver(Mutex<Option<Arc<DriverSignal>>>);

impl Driver {
    /// Records a new driver.
    pub(crate) fn begin(&self, signal: Arc<DriverSignal>) {
        *self.signal() = Some(signal);
    }

    /// Forgets the driver.
    pub(crate) fn end(&self) {
        self.signal().take();
    }

    /// Notifies the driver that it should compare its size with the requested one.
    pub(crate) fn notify(&self) {
        self.notify_if(|| true);
    }

    /// Notifies the driver if `is_necessary` returns true. Without a driver, no notification is
    /// necessary, because a driver reads the size when it starts.
    pub(crate) fn notify_if(&self, is_necessary: impl FnOnce() -> bool) {
        if let Some(signal) = &*self.signal()
            && is_necessary()
        {
            signal.configuration_changed();
        }
    }

    /// Locks the signal.
    fn signal(&self) -> MutexGuard<'_, Option<Arc<DriverSignal>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
