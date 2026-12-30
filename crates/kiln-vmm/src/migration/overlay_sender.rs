//! The transfer of an overlay from its files to the connection.
//!
//! A guest often writes to scattered sectors, so a message contains many parts. The sectors pass
//! through a buffer, because the files can bypass the page cache of the host.

use std::io;
use std::ops::{ControlFlow, Range};

use kiln_block::DiskPass;
use kiln_migration::{DepartingVm, MAX_PARTS, MAX_SECTORS, MigrationError, SECTOR_BYTES};
use kiln_snapshot::{Run, runs};

use super::MigrationConnection;
use crate::SnapshotError;

/// The sectors of an overlay in one pass over the disks.
#[derive(Debug)]
pub(crate) struct OverlayPass {
    /// The ID of the disk.
    pub(crate) disk: String,
    /// The sectors.
    pub(crate) sectors: DiskPass,
}

impl OverlayPass {
    /// Returns the number of bytes to copy.
    pub(crate) fn size(&self) -> u64 {
        self.sectors.size()
    }
}

/// The source of the sectors of one overlay.
#[derive(Debug)]
pub(crate) struct OverlaySender<'vm> {
    /// The connection.
    vm: &'vm mut DepartingVm<MigrationConnection, MigrationConnection>,
    /// The position of the disk in the outline.
    disk: u32,
    /// The sectors with content that have not been sent yet.
    content: Parts,
    /// Their content.
    data: Vec<u8>,
    /// The sectors with zeros that have not been named yet. The destination cannot omit them,
    /// because its base may have other content.
    zeros: Parts,
}

/// The sectors of a message.
#[derive(Debug, Default)]
struct Parts {
    /// The sectors, in increasing order.
    ranges: Vec<Range<u64>>,
    /// Their number.
    count: u64,
}

impl<'vm> OverlaySender<'vm> {
    /// Sends the sectors of a pass. `disk` is the position of the disk in the outline. `goes_on` is
    /// called regularly with the size of the next piece, and stops the transfer by returning
    /// `false`.
    pub(crate) fn send(
        vm: &'vm mut DepartingVm<MigrationConnection, MigrationConnection>,
        disk: u32,
        pass: &OverlayPass,
        goes_on: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<()>, SnapshotError> {
        let mut sender = Self {
            vm,
            disk,
            content: Parts::default(),
            data: Vec::new(),
            zeros: Parts::default(),
        };
        let mut failure = None;
        let read = pass.sectors.read(goes_on, |first, data| {
            sender.add(first, data).map_err(|error| {
                failure = Some(error);
                io::ErrorKind::Other.into()
            })
        });
        if let Some(error) = failure {
            return Err(error.into());
        }
        let read = read.map_err(|source| SnapshotError::OverlayNotRead {
            disk: pass.disk.clone(),
            source,
        })?;
        // The next pass can contain the same sectors, so nothing may remain.
        sender.send_content()?;
        sender.send_zeros()?;
        Ok(read)
    }

    /// Adds consecutive sectors, starting at `first`, with this content.
    fn add(&mut self, first: u64, data: &[u8]) -> Result<(), MigrationError> {
        // A run consists of whole sectors, because its limits are multiples of 4096 bytes or the
        // end of the data.
        let sector_at = |position: usize| {
            let position = u64::try_from(position).unwrap_or(u64::MAX);
            first.saturating_add(position / SECTOR_BYTES)
        };
        for run in runs(data) {
            match run {
                Run::Content(part) => {
                    let sectors = sector_at(part.start)..sector_at(part.end);
                    if !self.content.has_room_for(&sectors) {
                        self.send_content()?;
                    }
                    self.data
                        .extend_from_slice(data.get(part).unwrap_or_default());
                    self.content.push(sectors);
                }
                Run::Zeros(part) => {
                    let sectors = sector_at(part.start)..sector_at(part.end);
                    if !self.zeros.has_room_for(&sectors) {
                        self.send_zeros()?;
                    }
                    self.zeros.push(sectors);
                }
            }
        }
        Ok(())
    }

    /// Sends the sectors with content.
    fn send_content(&mut self) -> Result<(), MigrationError> {
        let content = std::mem::take(&mut self.content);
        if !content.ranges.is_empty() {
            self.vm
                .send_sectors(self.disk, &content.ranges, &self.data)?;
            self.data.clear();
        }
        Ok(())
    }

    /// Names the sectors with zeros.
    fn send_zeros(&mut self) -> Result<(), MigrationError> {
        let zeros = std::mem::take(&mut self.zeros);
        if !zeros.ranges.is_empty() {
            self.vm.send_zero_sectors(self.disk, &zeros.ranges)?;
        }
        Ok(())
    }
}

impl Parts {
    /// Returns whether a message can contain these sectors too.
    fn has_room_for(&self, sectors: &Range<u64>) -> bool {
        let count = sectors.end.saturating_sub(sectors.start);
        self.ranges.len() < MAX_PARTS && self.count.saturating_add(count) <= MAX_SECTORS
    }

    /// Adds sectors above all others.
    fn push(&mut self, sectors: Range<u64>) {
        let count = sectors.end.saturating_sub(sectors.start);
        self.count = self.count.saturating_add(count);
        match self.ranges.last_mut() {
            Some(last) if last.end == sectors.start => last.end = sectors.end,
            _ => self.ranges.push(sectors),
        }
    }
}
