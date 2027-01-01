//! The files from which the content of a disk with an overlay is copied.

use std::fs::File;
use std::io;
use std::iter;
use std::ops::{ControlFlow, Range};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_direct_io::AlignedBuffer;
use kiln_file_sync::check_write_back;
use kiln_overlay::{LocatedSectors, Piece, Place, SECTOR_SIZE, SyncFailed};

/// The size of the buffer for reads, which is a multiple of the sector size.
const BUFFER_SIZE: usize = 1 << 20;

/// The open files of a disk, without its base. A copy never contains sectors of the base.
#[derive(Clone, Debug)]
pub(crate) struct DiskSource {
    /// The file of the overlay.
    pub(crate) overlay: Arc<File>,
    /// The files of the layers, the lowest first.
    pub(crate) layers: Vec<Arc<File>>,
    /// Whether the storage has lost data of the disk. The host reports this only once. See
    /// [`OverlayFile`](crate::overlay_file::OverlayFile) for the order of accesses.
    pub(crate) has_lost_data: Arc<AtomicBool>,
}

impl DiskSource {
    /// Checks that the storage has not lost data of the disk. After a read, this shows that the
    /// read has returned what the guest has written.
    ///
    /// # Errors
    ///
    /// Fails if the storage has lost data, also in all later calls.
    pub(crate) fn check(&self) -> io::Result<()> {
        for file in iter::once(&self.overlay).chain(&self.layers) {
            check_write_back(file)
                .inspect_err(|_| self.has_lost_data.store(true, Ordering::Relaxed))?;
        }
        if self.has_lost_data.load(Ordering::Relaxed) {
            return Err(io::Error::other(SyncFailed));
        }
        Ok(())
    }

    /// Returns the file that contains a piece of these sectors, and the position of the piece in
    /// it.
    pub(crate) fn locate(
        &self,
        sectors: &LocatedSectors,
        piece: &Piece,
    ) -> io::Result<(&File, Range<u64>)> {
        let file = match piece.place {
            Place::Overlay => Some(&self.overlay),
            Place::Layer(number) => self.layers.get(number),
            Place::Base | Place::BeyondBase => None,
        };
        let start = sectors.source_position(piece.place, piece.sectors.start);
        let source = file.zip(start).map(|(file, start)| {
            let end = start.saturating_add(size_of(&piece.sectors));
            (&**file, start..end)
        });
        source.ok_or_else(|| io::Error::other("the overlay lacks a sector"))
    }

    /// Reads these sectors, and passes them to `write` in parts of at most 1 MiB, each with its
    /// first sector. Before each piece, this method calls `goes_on` with the size of the piece in
    /// bytes, and stops if it returns `false`.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read, if the storage has lost data, or if `write` fails.
    pub(crate) fn read(
        &self,
        sectors: &LocatedSectors,
        mut goes_on: impl FnMut(u64) -> bool,
        mut write: impl FnMut(u64, &[u8]) -> io::Result<()>,
    ) -> io::Result<ControlFlow<()>> {
        // The files can be open for direct I/O.
        let mut buffer = AlignedBuffer::with_room_for(BUFFER_SIZE);
        let outcome = for_each_piece(sectors, |piece| {
            if !goes_on(size_of(&piece.sectors)) {
                return Ok(ControlFlow::Break(()));
            }
            let (file, mut source) = self.locate(sectors, piece)?;
            let mut sector = piece.sectors.start;
            while source.start < source.end {
                let left = usize::try_from(source.end.saturating_sub(source.start));
                let size = left.unwrap_or(usize::MAX).min(BUFFER_SIZE);
                write(sector, buffer.read(file, source.start, size)?)?;
                let size = u64::try_from(size).unwrap_or(u64::MAX);
                source.start = source.start.saturating_add(size);
                sector = sector.saturating_add(size / SECTOR_SIZE);
            }
            Ok(ControlFlow::Continue(()))
        })?;
        self.check()?;
        Ok(outcome)
    }
}

/// Calls `visit` for each run of the sectors, until it returns a break.
pub(crate) fn for_each_piece(
    sectors: &LocatedSectors,
    mut visit: impl FnMut(&Piece) -> io::Result<ControlFlow<()>>,
) -> io::Result<ControlFlow<()>> {
    let mut next = 0;
    while let Some(piece) = sectors.next_piece(next) {
        if visit(&piece)?.is_break() {
            return Ok(ControlFlow::Break(()));
        }
        next = piece.sectors.end;
    }
    Ok(ControlFlow::Continue(()))
}

/// Returns the size of these sectors in bytes.
pub(crate) fn size_of(sectors: &Range<u64>) -> u64 {
    let count = sectors.end.saturating_sub(sectors.start);
    count.saturating_mul(SECTOR_SIZE)
}
