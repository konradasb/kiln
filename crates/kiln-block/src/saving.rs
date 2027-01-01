//! Copies a disk to a file of a snapshot.
//!
//! The file is a layer in the format of `kiln-overlay`. A restored VM reads it in place, and any
//! number of VMs can share it.
//!
//! The guest can run during the copy. Sectors that it could overwrite are copied first: see
//! [`CopyGuard`]. The layers below the overlay never change, and follow afterwards.

use std::fs::File;
use std::io;
use std::ops::{ControlFlow, Range};

use kiln_overlay::{ChangesSince, ContentId, Piece, Place, SECTOR_SIZE, SavedPart, SnapshotLayer};
use thiserror::Error;

use crate::copy_guard::CopyGuard;
use crate::copying::copy_range;
use crate::disk_source::{DiskSource, for_each_piece, size_of};

/// The copy of a disk for a snapshot.
///
/// The device must be at rest during the lifetime of the copy, unless [`Self::guard`] was passed to
/// [`Block::guard_copy`](crate::Block::guard_copy) before the device continued.
#[derive(Debug)]
pub struct DiskCopy {
    /// The sectors to copy.
    layer: SnapshotLayer,
    /// The files that contain them.
    source: DiskSource,
    /// Holds writes of the guest to uncopied sectors.
    guard: CopyGuard,
}

/// A failed copy of a disk.
#[derive(Debug, Error)]
#[error("cannot copy a disk to the snapshot: {source}")]
pub struct CopyError {
    /// The index of the disk in the arguments of [`write_copies`].
    pub position: usize,
    /// The cause.
    pub source: io::Error,
}

/// Copies disks to `files`, which must be empty, and waits until all of them are durable. The file
/// of a disk without data to copy stays empty.
///
/// Before each step, this function calls `goes_on` with the size of the step in bytes, and stops if
/// it returns `false`. The steps of all disks are interleaved, because a guest may wait for any of
/// them.
///
/// # Errors
///
/// Fails if a file cannot be read or written, or if the storage of a disk has lost data.
pub fn write_copies(
    copies: &[(&DiskCopy, &File)],
    mut goes_on: impl FnMut(u64) -> bool,
) -> Result<ControlFlow<()>, CopyError> {
    let failed = |position| move |source| CopyError { position, source };
    while let Some((position, copy, target, sectors)) = next_step(copies) {
        if !goes_on(size_of(&sectors)) {
            return Ok(ControlFlow::Break(()));
        }
        let piece = Piece {
            sectors,
            place: Place::Overlay,
        };
        copy.write_piece(&piece, target).map_err(failed(position))?;
        copy.guard.finish_step(piece.sectors);
    }
    // From here on, no write of a guest waits.
    for (position, (copy, target)) in copies.iter().enumerate() {
        let outcome = copy.write_layers(target, &mut goes_on);
        if outcome.map_err(failed(position))?.is_break() {
            return Ok(ControlFlow::Break(()));
        }
    }
    for (position, (copy, target)) in copies.iter().enumerate() {
        copy.source.check().map_err(failed(position))?;
        if copy.part() != SavedPart::Nothing {
            copy.layer.complete(target).map_err(failed(position))?;
        }
    }
    Ok(ControlFlow::Continue(()))
}

/// Returns the next sectors to copy from an overlay, with the index of the disk, its copy and its
/// file. Sectors for which a write waits have priority.
fn next_step<'copies>(
    copies: &'copies [(&DiskCopy, &File)],
) -> Option<(usize, &'copies DiskCopy, &'copies File, Range<u64>)> {
    let find = |next: fn(&CopyGuard) -> Option<Range<u64>>| {
        let mut copies = copies.iter().enumerate();
        copies.find_map(|(position, (copy, target))| {
            Some((position, *copy, *target, next(&copy.guard)?))
        })
    };
    find(CopyGuard::next_urgent).or_else(|| find(CopyGuard::next))
}

impl DiskCopy {
    /// Returns a copy from these files.
    ///
    /// # Errors
    ///
    /// Fails if this process has too many open files.
    pub(crate) fn new(layer: SnapshotLayer, source: DiskSource) -> io::Result<Self> {
        Ok(Self {
            guard: CopyGuard::new(layer.uncopied_sectors())?,
            layer,
            source,
        })
    }

    /// Returns the guard that allows the guest to run during the copy.
    #[must_use]
    pub fn guard(&self) -> CopyGuard {
        self.guard.clone()
    }

    /// Returns the scope of the copy.
    #[must_use]
    pub fn part(&self) -> SavedPart {
        self.layer.part()
    }

    /// Returns the ID of the disk contents in the snapshot, which the highest layer of a restored
    /// disk must have.
    #[must_use]
    pub fn content_id(&self) -> ContentId {
        self.layer.content_id()
    }

    /// Returns the number of bytes to copy.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.layer.sector_count().saturating_mul(SECTOR_SIZE)
    }

    /// Returns the start of the change tracking after a successful snapshot: see
    /// [`Block::replace_changes`](crate::Block::replace_changes).
    #[must_use]
    pub fn changes_afterwards(&self) -> ChangesSince {
        self.layer.changes_afterwards()
    }

    /// Copies the sectors that are in layers below the overlay.
    fn write_layers(
        &self,
        target: &File,
        mut goes_on: impl FnMut(u64) -> bool,
    ) -> io::Result<ControlFlow<()>> {
        // The guest may have overwritten the sectors of the overlay since their copy.
        for_each_piece(self.layer.contents(), |piece| match piece.place {
            Place::Overlay => Ok(ControlFlow::Continue(())),
            Place::Layer(_) | Place::Base | Place::BeyondBase => {
                if !goes_on(size_of(&piece.sectors)) {
                    return Ok(ControlFlow::Break(()));
                }
                self.write_piece(piece, target)?;
                Ok(ControlFlow::Continue(()))
            }
        })
    }

    /// Copies sectors to the file of the snapshot.
    fn write_piece(&self, piece: &Piece, target: &File) -> io::Result<()> {
        let (file, source) = self.source.locate(self.layer.contents(), piece)?;
        let position = self.layer.data_position(piece.sectors.start);
        copy_range(file, target, source, position)
    }

    /// Returns the length of the file that [`write_copies`] creates.
    #[must_use]
    pub fn file_size(&self) -> u64 {
        match self.part() {
            SavedPart::Nothing => 0,
            SavedPart::Full | SavedPart::Changes => self.layer.file_size(),
        }
    }

    /// Passes the content of that file to `write` in parts, each with its position. The positions
    /// increase, and the gaps between the parts are zeros. Before each part, this method calls
    /// `goes_on` with its size in bytes, and stops if it returns `false`.
    ///
    /// The device must be at rest until this method returns, because the order of the sectors is
    /// fixed.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read, if the storage has lost data, or if `write` fails.
    pub fn read(
        &self,
        goes_on: impl FnMut(u64) -> bool,
        mut write: impl FnMut(u64, &[u8]) -> io::Result<()>,
    ) -> io::Result<ControlFlow<()>> {
        if self.part() == SavedPart::Nothing {
            return Ok(ControlFlow::Continue(()));
        }
        self.layer.write_metadata(&mut write)?;
        let outcome = self
            .source
            .read(self.layer.contents(), goes_on, |sector, data| {
                write(self.layer.data_position(sector), data)
            })?;
        // After any outcome, the caller does not read the disk again.
        self.guard.end();
        Ok(outcome)
    }
}

/// After the end of the copy, no write may wait for it.
impl Drop for DiskCopy {
    fn drop(&mut self) {
        self.guard.end();
    }
}
