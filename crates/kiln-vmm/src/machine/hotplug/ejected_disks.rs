//! Disks that the guest has ejected, but whose overlays lack some of its writes.
//!
//! The time to make an overlay durable depends on how much the guest has written, and nothing can
//! interrupt the system call. The control thread of the VM must not wait for it, because it could
//! not answer its clients in the meantime. The loader thread therefore writes the overlay while the
//! machine still has the disk, and the machine removes the disk after that.
//!
//! The disk stays in the slot, in the spec and in snapshots until then, so no other operation needs
//! to know of this state. A guest that uses the disk again in spite of its ejection loses the disk
//! nevertheless, and the control thread waits for these later writes.

use std::mem;
use std::sync::Arc;

use kiln_block::Block;

use super::RemovableDevice;
use crate::DeviceKind;
use crate::machine::Parts;
use crate::machine::board::SlotDevice;

/// The progress of the writes to the overlays of ejected disks.
#[derive(Debug, Default)]
pub(in crate::machine) enum EjectedDisks {
    /// No removal waits for an overlay.
    #[default]
    None,
    /// The loader thread is writing the overlays of these disks.
    BeingWritten(Vec<Arc<Block>>),
    /// The loader thread has written the overlays of these disks, or has failed to. They can be
    /// removed.
    Written(Vec<Arc<Block>>),
}

impl Parts {
    /// Returns the removable devices that the guest has ejected since the last call, in the order
    /// for [`Self::unplug`].
    ///
    /// If the overlay of such a disk is incomplete, this method only starts to write it, and
    /// returns no devices until the end of the writes. The guest ejects devices rarely, so the
    /// other ones wait too.
    pub(crate) fn take_ejected(&mut self) -> Vec<SlotDevice> {
        let written = match mem::take(&mut self.ejected_disks) {
            EjectedDisks::None => Vec::new(),
            EjectedDisks::Written(disks) => disks,
            unfinished @ EjectedDisks::BeingWritten(_) => {
                self.ejected_disks = unfinished;
                return Vec::new();
            }
        };
        let mut ejected = self.board.take_ejected();
        ejected.retain(|device| self.positions().device_at(*device).is_some());
        let disks = ejected
            .iter()
            .filter_map(|device| self.ejected_disk(*device));
        let incomplete: Vec<_> = disks
            .filter(|disk| disk.disk_writer().has_changes())
            .map(Arc::clone)
            .collect();
        // A second attempt would not succeed if the host cannot write an overlay.
        let was_written = |disk| written.iter().any(|other| Arc::ptr_eq(disk, other));
        if incomplete.iter().all(was_written) {
            return ejected;
        }
        self.board.defer_ejected(&ejected);
        let writers = incomplete.iter().map(|disk| disk.disk_writer());
        self.loader.write_ejected_disks(writers.collect());
        self.ejected_disks = EjectedDisks::BeingWritten(incomplete);
        Vec::new()
    }

    /// Records that the loader thread has written the overlays of the ejected disks.
    pub(crate) fn end_writes_of_ejected(&mut self) {
        // After a reset, the event is about disks that no longer exist.
        if let EjectedDisks::BeingWritten(disks) = &mut self.ejected_disks {
            self.ejected_disks = EjectedDisks::Written(mem::take(disks));
        }
    }

    /// Waits until the loader thread has written the overlays of the ejected disks. Returns whether
    /// there were any.
    pub(crate) fn await_writes_of_ejected(&mut self) -> bool {
        let is_writing = matches!(self.ejected_disks, EjectedDisks::BeingWritten(_));
        if is_writing {
            if let Err(error) = self.loader.wait_until_idle() {
                log::error!("the overlay of an ejected disk may lack the last writes: {error}");
            }
            self.end_writes_of_ejected();
        }
        is_writing
    }

    /// Returns the disk that is this device, if the device is one.
    fn ejected_disk(&self, device: SlotDevice) -> Option<&Arc<Block>> {
        let RemovableDevice { kind, index } = self.positions().device_at(device)?;
        let disk = self.io_devices.disks.get(index);
        disk.filter(|_| kind == DeviceKind::Disk)
    }
}
