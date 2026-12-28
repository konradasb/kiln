//! The destination of a migration, as the source sees it.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use kiln_migration::{DepartingVm, MigrationError, Offer};

use super::{MigrationConnection, Outline};
use crate::SnapshotError;

/// The smallest transfer whose speed is measured. The socket buffers take a smaller one at once.
const MIN_MEASURED_BYTES: u64 = 16 << 20;

/// A connection to an empty Kiln process that waits for a VM.
#[derive(Debug)]
pub struct MigrationTarget {
    /// The connection.
    connection: MigrationConnection,
    /// Cleared when the migration is cancelled.
    is_wanted: Arc<AtomicBool>,
    /// The maximum pause of the guest for the remaining memory.
    max_pause: Duration,
    /// The description of the VM. It is set before any other thread uses the target.
    offer: OnceLock<Offer>,
    /// The state of the transfer. Only the loader thread uses it for a long time.
    transfer: Mutex<Transfer>,
}

/// The state of a transfer.
#[derive(Debug, Default)]
pub(crate) struct Transfer {
    /// The VM, after the destination has accepted it and until all contents are sent.
    pub(crate) vm: Option<DepartingVm<MigrationConnection, MigrationConnection>>,
    /// The time that the destination needed for one MiB, if it is known.
    time_per_mebibyte: Option<Duration>,
}

impl MigrationTarget {
    /// Uses this connection. The migration fails if the guest writes so much that its pause would
    /// probably be longer than `max_pause`.
    ///
    /// # Errors
    ///
    /// Fails if the file is not a socket.
    pub fn new(connection: File, max_pause: Duration) -> io::Result<Self> {
        if !connection.metadata()?.file_type().is_socket() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the file is not a socket",
            ));
        }
        let is_wanted = Arc::new(AtomicBool::new(true));
        Ok(Self {
            connection: MigrationConnection::new(connection, Arc::clone(&is_wanted))?,
            is_wanted,
            max_pause,
            offer: OnceLock::new(),
            transfer: Mutex::default(),
        })
    }

    /// Returns the flag that a cancellation clears.
    pub(crate) fn is_wanted(&self) -> &Arc<AtomicBool> {
        &self.is_wanted
    }

    /// Sets the outline of the VM and the frequency of its counters, for the offer to the
    /// destination.
    pub(crate) fn describe(&self, outline: &Outline, counter_hz: u64) -> Result<(), SnapshotError> {
        let outline = serde_json::to_vec(outline).map_err(io::Error::from);
        // A second description would be the same.
        let _ = self.offer.set(Offer {
            outline: outline.map_err(MigrationError::from)?,
            counter_hz: Some(counter_hz),
        });
        Ok(())
    }

    /// Returns the state of the transfer. The first call offers the VM to the destination, and
    /// waits for the answer.
    pub(crate) fn transfer(&self) -> Result<MutexGuard<'_, Transfer>, MigrationError> {
        let mut transfer = self.lock();
        if transfer.vm.is_none() {
            let undescribed = Offer::default();
            let offer = self.offer.get().unwrap_or(&undescribed);
            let (replies, messages) = (self.connection.clone(), self.connection.clone());
            transfer.vm = Some(DepartingVm::offer(replies, messages, offer)?);
        }
        Ok(transfer)
    }

    /// Checks that the pause for the transfer of `bytes` is probably short enough.
    pub(crate) fn check_pause(&self, bytes: u64) -> Result<(), SnapshotError> {
        let time = self.lock().time_per_mebibyte.unwrap_or_default();
        let mebibytes = u32::try_from(bytes >> 20).unwrap_or(u32::MAX);
        let expected = time.saturating_mul(mebibytes);
        if expected > self.max_pause {
            let limit = self.max_pause;
            return Err(SnapshotError::PauseTooLong { expected, limit });
        }
        Ok(())
    }

    /// Locks the state of the transfer.
    fn lock(&self) -> MutexGuard<'_, Transfer> {
        self.transfer.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Transfer {
    /// Records the speed of a transfer.
    pub(crate) fn note_speed(&mut self, bytes: u64, started: Instant) {
        if bytes >= MIN_MEASURED_BYTES {
            let mebibytes = u32::try_from(bytes >> 20).unwrap_or(u32::MAX);
            self.time_per_mebibyte = started.elapsed().checked_div(mebibytes);
        }
    }
}
