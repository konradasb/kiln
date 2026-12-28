//! Disk contents for a live migration, which copies them while the guest writes to them.
//!
//! The migration copies all sectors above the listed layers, and then repeatedly those that were
//! written since. The overlay therefore logs all writes until the [`SectorTransfer`] is dropped. A
//! write is logged after its completion, like in the map. A pass can read the old data, the new
//! data, or a mixture of both, because the log then makes the next pass copy the sectors again. The
//! last pass runs without any write in flight.

use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use super::located::LocatedSectors;
use super::{Overlay, OverlayError};
use crate::commit::SyncFailed;
use crate::sector_map::SectorMap;

/// The log of an overlay for the sectors that are written during a transfer. It is active while the
/// transfer exists.
#[derive(Debug, Default)]
pub(super) struct WriteLog(Weak<Mutex<SectorMap>>);

/// The transfer of the sectors above the listed layers of a disk.
#[derive(Debug)]
pub struct SectorTransfer {
    /// The state of the disk, including all sectors that were added to `remaining`.
    source: Overlay,
    /// The sectors written since the last call of [`Self::note_written`]. The overlay refers to
    /// this log.
    written: Arc<Mutex<SectorMap>>,
    /// The sectors that are left to copy.
    remaining: SectorMap,
}

impl WriteLog {
    /// Records written sectors, if a transfer is in progress.
    pub(super) fn insert(&self, sectors: Range<u64>) {
        if let Some(log) = self.0.upgrade() {
            lock(&log).insert(sectors);
        }
    }
}

impl Overlay {
    /// Starts a transfer. The guest can write to the disk at any time. The caller then has to call
    /// [`SectorTransfer::add_all_above`], which takes longer. A second transfer ends the log of the
    /// first one.
    ///
    /// # Errors
    ///
    /// Fails if a previous sync failed, so that data may be lost.
    pub fn begin_transfer(&mut self) -> Result<SectorTransfer, OverlayError> {
        self.check_syncs()?;
        let written = Arc::default();
        self.write_log = WriteLog(Arc::downgrade(&written));
        Ok(SectorTransfer {
            source: self.detached(),
            written,
            remaining: SectorMap::default(),
        })
    }

    /// Checks that no sync of the overlay has failed. After a failure, the file can lack data that
    /// the guest has written.
    ///
    /// # Errors
    ///
    /// Fails if a sync has failed.
    pub fn check_syncs(&self) -> Result<(), OverlayError> {
        if self.committer.has_lost_data() {
            return Err(std::io::Error::other(SyncFailed).into());
        }
        Ok(())
    }
}

impl SectorTransfer {
    /// Adds all sectors above the lowest `listed_count` layers.
    pub fn add_all_above(&mut self, listed_count: usize) {
        self.remaining.insert_all(&self.source.above(listed_count));
    }

    /// Adds the sectors that were written since the last call, or since the start.
    pub fn note_written(&mut self) {
        let written = std::mem::take(&mut *lock(&self.written));
        self.source.map.insert_all(&written);
        self.remaining.insert_all(&written);
    }

    /// Returns the number of sectors that are left to copy.
    #[must_use]
    pub fn remaining_count(&self) -> u64 {
        self.remaining.count()
    }

    /// Returns the sectors that are left, for the next pass. They then no longer count as left.
    #[must_use = "the sectors must be copied"]
    pub fn take_remaining(&mut self) -> LocatedSectors {
        let sectors = std::mem::take(&mut self.remaining);
        LocatedSectors::new(sectors, self.source.detached())
    }
}

/// Locks a log.
fn lock(log: &Mutex<SectorMap>) -> MutexGuard<'_, SectorMap> {
    log.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
