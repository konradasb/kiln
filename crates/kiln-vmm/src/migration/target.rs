//! The destination of a migration, as the source sees it.

use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use kiln_migration::{DepartingVm, MigrationError, Offer};
use kiln_spec::DiskSpec;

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
    /// The maximum pause of the guest for the remaining memory and overlays.
    max_pause: Duration,
    /// The IDs of the disks whose persistent overlays are copied.
    copied_overlays: BTreeSet<String>,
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
    /// The time that the destination needed for one MiB of the memory, if it is known.
    time_per_mebibyte: Option<Duration>,
    /// The time for one MiB of the overlays, including a sync.
    time_per_overlay_mebibyte: Option<Duration>,
    /// The duration of the last sync of the overlays.
    sync_time: Duration,
    /// The time that the disks which are not copied needed to become durable in the last pass.
    disk_time: Duration,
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
            copied_overlays: BTreeSet::new(),
            offer: OnceLock::new(),
            transfer: Mutex::default(),
        })
    }

    /// Also copies the persistent overlays of these disks. The destination creates the files, and
    /// needs only the bases and the layers. The overlays of all other disks must be on storage that
    /// both sides share.
    #[must_use]
    pub fn copying_overlays(self, disks: BTreeSet<String>) -> Self {
        Self {
            copied_overlays: disks,
            ..self
        }
    }

    /// Returns whether the persistent overlay of this disk is copied.
    pub(crate) fn copies_overlay_of(&self, disk: &DiskSpec) -> bool {
        let id = disk.id.as_ref();
        id.is_some_and(|id| self.copied_overlays.contains(id))
    }

    /// Returns the IDs of the disks whose persistent overlays are copied.
    pub(crate) fn copied_overlays(&self) -> &BTreeSet<String> {
        &self.copied_overlays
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

    /// Checks that the pause for the transfer of this much memory and of this much of the overlays
    /// is probably short enough.
    pub(crate) fn check_pause(
        &self,
        memory_bytes: u64,
        overlay_bytes: u64,
    ) -> Result<(), SnapshotError> {
        let expected = self.lock().expected_time(memory_bytes, overlay_bytes);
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
    /// Records the speed of a transfer of the memory.
    pub(crate) fn note_speed(&mut self, bytes: u64, time: Duration) {
        if let Some(time) = time_per_mebibyte(bytes, time) {
            self.time_per_mebibyte = Some(time);
        }
    }

    /// Records the speed of a transfer of the overlays, and the duration of the sync at its end.
    pub(crate) fn note_overlay_speed(&mut self, bytes: u64, time: Duration, sync_time: Duration) {
        if let Some(time) = time_per_mebibyte(bytes, time) {
            self.time_per_overlay_mebibyte = Some(time);
        }
        self.sync_time = sync_time;
    }

    /// Records the time that the disks which are not copied needed to become durable.
    pub(crate) fn note_disk_time(&mut self, time: Duration) {
        self.disk_time = time;
    }

    /// Returns the probable duration of a pause for the transfer of this much memory and of this
    /// much of the overlays.
    fn expected_time(&self, memory_bytes: u64, overlay_bytes: u64) -> Duration {
        let of_memory = self.time_per_mebibyte.unwrap_or_default();
        let of_overlays = self.time_per_overlay_mebibyte.unwrap_or(of_memory);
        let time = |time: Duration, bytes| time.saturating_mul(whole_mebibytes(bytes));
        // The destination completes the overlays with three syncs, and each earlier message
        // requested two.
        let syncs = self.sync_time.saturating_mul(3) / 2;
        time(of_memory, memory_bytes)
            .saturating_add(time(of_overlays, overlay_bytes))
            .saturating_add(syncs)
            .saturating_add(self.disk_time)
    }
}

/// Returns the time for one MiB, if the transfer is large enough for a measurement.
fn time_per_mebibyte(bytes: u64, time: Duration) -> Option<Duration> {
    let is_measurable = bytes >= MIN_MEASURED_BYTES;
    is_measurable
        .then(|| time.checked_div(whole_mebibytes(bytes)))
        .flatten()
}

/// Returns the number of whole MiB.
fn whole_mebibytes(bytes: u64) -> u32 {
    u32::try_from(bytes >> 20).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_expected_pause_includes_the_overlays() {
        let milliseconds = Duration::from_millis;
        let mut transfer = Transfer::default();
        assert_eq!(transfer.expected_time(1 << 30, 1 << 30), Duration::ZERO);
        transfer.time_per_mebibyte = Some(milliseconds(1));
        // The speed of the overlays is unknown, because they are small.
        assert_eq!(transfer.expected_time(5 << 20, 2 << 20), milliseconds(7));
        transfer.note_overlay_speed(1 << 20, milliseconds(500), milliseconds(20));
        assert_eq!(transfer.expected_time(5 << 20, 0), milliseconds(35));
        transfer.note_overlay_speed(32 << 20, milliseconds(320), milliseconds(2));
        let expected = transfer.expected_time(5 << 20, 2 << 20);
        assert_eq!(expected, milliseconds(5 + 20 + 3));
        // Each pass replaces the time of the last one.
        transfer.note_disk_time(milliseconds(900));
        transfer.note_disk_time(milliseconds(4));
        let expected = transfer.expected_time(5 << 20, 2 << 20);
        assert_eq!(expected, milliseconds(5 + 20 + 3 + 4));
    }
}
