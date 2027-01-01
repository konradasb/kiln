//! Devices whose session could not start, because the host lacked a resource.
//!
//! A session needs resources of the host, such as entries of an epoll instance and file
//! descriptors. Linux does not reset a device by itself, so a device that gave up would stay
//! unusable until a reboot. It waits instead: the guest finds it slow, and the owner of the
//! transports starts it again as soon as the resource is back. A device waits in the same way for
//! its own queues, if a worker returns them late after a cancelled pause.

use std::error::Error;
use std::io::{self, ErrorKind};
use std::iter;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rustix::io::Errno;

use crate::synchronization::{AtomicBool, Event};

/// Tells the owner of several transports that a device waits for a resource of the host, or for its
/// queues.
#[derive(Debug)]
pub struct WaitingDevices {
    /// Whether a device may be waiting.
    is_any: AtomicBool,
    /// Wakes up the owner, because a vCPU thread can start a session too.
    wakeup: Arc<Event>,
}

impl WaitingDevices {
    /// Returns the state without a waiting device. `wakeup` is signalled for each new one.
    #[must_use]
    pub fn new(wakeup: Arc<Event>) -> Self {
        Self {
            is_any: AtomicBool::new(false),
            wakeup,
        }
    }

    /// Returns whether a device may be waiting. The owner then calls
    /// [`PciTransport::start_waiting`](crate::PciTransport::start_waiting) for each transport after
    /// a while.
    #[must_use]
    pub fn is_any(&self) -> bool {
        self.is_any.load(Ordering::Acquire)
    }

    /// Returns the same as [`Self::is_any`], and forgets the devices. Those that still wait after
    /// another attempt report it again.
    #[must_use]
    pub fn take(&self) -> bool {
        self.is_any.swap(false, Ordering::AcqRel)
    }

    /// Records a waiting device.
    pub(crate) fn add(&self) {
        // The owner looks at the record after the wakeup.
        self.is_any.store(true, Ordering::Release);
        self.wakeup.signal();
    }
}

/// Returns whether the cause of an error is a resource that the host may have again later: files,
/// memory or epoll entries.
pub(crate) fn is_shortage(error: &io::Error) -> bool {
    let first: &(dyn Error + 'static) = error;
    let mut causes = iter::successors(Some(first), |&cause| cause.source());
    causes.any(|cause| {
        let cause = cause.downcast_ref::<io::Error>();
        cause.is_some_and(|cause| {
            matches!(
                cause.kind(),
                ErrorKind::OutOfMemory | ErrorKind::StorageFull | ErrorKind::WouldBlock
            ) || matches!(
                Errno::from_io_error(cause),
                Some(Errno::MFILE | Errno::NFILE | Errno::NOBUFS)
            )
        })
    })
}

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use kiln_hypervisor::HypervisorError;
    use kiln_interrupts::InterruptError;

    use super::*;

    #[test]
    fn a_shortage_is_recognised_below_other_errors() {
        for shortage in [
            Errno::MFILE,
            Errno::NFILE,
            Errno::NOMEM,
            Errno::NOSPC,
            Errno::AGAIN,
        ] {
            assert!(is_shortage(&shortage.into()), "{shortage}");
            let event = InterruptError::Event {
                source: shortage.into(),
            };
            assert!(is_shortage(&io::Error::other(event)), "{shortage}");
            let refused = InterruptError::Hypervisor(HypervisorError::Refused {
                action: "route an interrupt",
                source: shortage.into(),
            });
            assert!(is_shortage(&io::Error::other(refused)), "{shortage}");
        }
        for permanent in [
            Errno::INVAL.into(),
            Errno::PERM.into(),
            io::Error::other("the driver enabled no queue"),
            io::Error::other(InterruptError::NoLineLeft),
        ] {
            assert!(!is_shortage(&permanent), "{permanent}");
        }
    }
}
