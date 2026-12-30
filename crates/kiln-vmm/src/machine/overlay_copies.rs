//! The overlays that a migration copies to the destination, usually while the guest is running.

use kiln_block::DiskTransfer;

use super::virtio_devices::error_of_overlay;
use super::{MachineError, Parts};
use crate::migration::OverlayPass;
use crate::snapshot::SnapshotTarget;

/// The transfers of all disks whose overlays are copied, with the IDs of the disks. The devices log
/// their writes until the drop.
#[derive(Debug, Default)]
pub(super) struct OverlayCopies(Vec<(String, DiskTransfer)>);

impl OverlayCopies {
    /// Starts to log the writes to the overlays. The devices can run.
    ///
    /// # Errors
    ///
    /// Fails if a disk has lost data of the guest, or is being stopped or started.
    pub(super) fn begin(parts: &Parts, target: &SnapshotTarget) -> Result<Self, MachineError> {
        let disks = parts.io_devices.disks.iter().zip(&parts.spec.disks);
        let copied = disks.filter(|(_, spec)| target.copies_overlay_of(spec));
        let transfers = copied.map(|(disk, spec)| {
            let transfer = disk.begin_transfer();
            let transfer = transfer.map_err(|source| error_of_overlay(spec, source))?;
            Ok((spec.id.clone().unwrap_or_default(), transfer))
        });
        transfers.collect::<Result<_, _>>().map(Self)
    }

    /// Adds the sectors that were written since the last call to the next pass.
    pub(super) fn note_written(&mut self) {
        for (_, transfer) in &mut self.0 {
            transfer.note_written();
        }
    }

    /// Returns the size of the next pass in bytes.
    pub(super) fn remaining(&self) -> u64 {
        let sizes = self.0.iter().map(|(_, transfer)| transfer.remaining());
        sizes.fold(0, u64::saturating_add)
    }

    /// Begins the next pass over all disks. The order is that in the spec, like in the outline.
    pub(super) fn begin_pass(&mut self) -> Vec<OverlayPass> {
        let transfers = self.0.iter_mut();
        let passes = transfers.map(|(disk, transfer)| OverlayPass {
            disk: disk.clone(),
            sectors: transfer.begin_pass(),
        });
        passes.collect()
    }
}
