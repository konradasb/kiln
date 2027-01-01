//! Lazy loading of memory from the files of a snapshot and its parents, with userfaultfd.

use std::collections::BTreeMap;
use std::io;
use std::os::fd::AsFd;
use std::sync::Arc;

use kiln_memory::{Backing, GuestMemory, MemoryError, RamRange, WithheldMemory};
use kiln_snapshot::MemoryChain;
use kiln_units::{ByteSize, GuestAddress};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

use crate::Progress;
use crate::pieces::{joined, pieces_of, pieces_with_data, positions_of, ranges_of};

/// The number of ranges above which the gaps between them are withheld too. Linux keeps a list of
/// the ranges, and a process can have about 65,000.
const MAX_RANGES: usize = 4096;

/// Guest memory that is read from the files of a snapshot on demand, one piece at a time.
///
/// The files must not change while pieces are missing.
#[derive(Debug)]
pub struct LazyMemory {
    /// The guest memory.
    memory: GuestMemory,
    /// The missing ranges. An access to them blocks.
    withheld: WithheldMemory,
    /// The staging memory, in which a piece is assembled before it is provided.
    staging: GuestMemory,
    /// The files.
    files: Arc<MemoryChain>,
    /// The missing pieces, by start address.
    missing: BTreeMap<GuestAddress, RamRange>,
}

impl LazyMemory {
    /// Withholds all memory for which the files have data. The memory must be all zeros and unused.
    /// The files contain the RAM ranges in order, without the gaps between them
    /// ([`GuestMemory::write_to_file`]).
    ///
    /// # Errors
    ///
    /// Fails if the files cannot be examined, or if the host does not let this process withhold
    /// memory, which requires Linux 6.8. No memory is withheld in this case.
    pub fn new(memory: &GuestMemory, files: Arc<MemoryChain>) -> Result<Self, MemoryError> {
        let mut pieces = pieces_with_data(memory, &files)?;
        let mut ranges = joined(&pieces);
        if ranges.len() > MAX_RANGES {
            ranges = ranges_of(memory);
            pieces = ranges.iter().copied().flat_map(pieces_of).collect();
        }
        let layout: Vec<_> = memory.regions().map(|(range, _)| range).collect();
        let staging = GuestMemory::new(&layout, Backing::Staging)?;
        let withheld = WithheldMemory::new(memory, &ranges)?;
        let lazy = Self {
            memory: memory.clone(),
            withheld,
            staging,
            files,
            missing: pieces
                .into_iter()
                .map(|piece| (piece.start, piece))
                .collect(),
        };
        memory.declare_missing(lazy.missing_size());
        Ok(lazy)
    }

    /// Returns the size of the missing memory.
    fn missing_size(&self) -> ByteSize {
        self.missing.values().fold(ByteSize::ZERO, |sum, piece| {
            sum.checked_add(piece.size).unwrap_or(sum)
        })
    }

    /// Provides each piece on its first access, until none is missing or `stop` is readable.
    ///
    /// # Errors
    ///
    /// Fails if a piece cannot be read. The memory then reports the loss
    /// ([`GuestMemory::check_content`]). Threads that access the piece stay blocked until this
    /// value is dropped, and would then read zeros. The caller must therefore stop the guest first.
    pub fn provide_until(&mut self, stop: impl AsFd) -> Result<Progress, Arc<MemoryError>> {
        let result = self.provide_wanted(stop).map_err(Arc::new);
        match &result {
            Ok(Progress::Complete) => self.memory.declare_complete(),
            Ok(Progress::Stopped) => {}
            Err(cause) => self.memory.declare_lost(Arc::clone(cause)),
        }
        result
    }

    /// Provides pieces until none is missing, or `stop` is readable.
    fn provide_wanted(&mut self, stop: impl AsFd) -> Result<Progress, MemoryError> {
        loop {
            while let Some(address) = self.withheld.take_wanted() {
                self.provide(address)?;
            }
            if self.missing.is_empty() {
                return Ok(Progress::Complete);
            }
            let mut files = [
                PollFd::new(&stop, PollFlags::IN),
                PollFd::new(&self.withheld, PollFlags::IN),
            ];
            match poll(&mut files, None) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(self.cannot_wait(error)),
            }
            let [stop, _] = files;
            if !stop.revents().is_empty() {
                return Ok(Progress::Stopped);
            }
        }
    }

    /// Provides the piece at this address. An access to a piece that was provided before is
    /// possible: several threads may have waited for it, or the guest has discarded a page since.
    fn provide(&mut self, address: GuestAddress) -> Result<(), MemoryError> {
        let candidate = self.missing.range(..=address).next_back();
        let candidate = candidate.map(|(_, piece)| *piece);
        let Some(piece) = candidate.filter(|piece| piece.contains(address)) else {
            return self.withheld.provide_again(address);
        };
        // A previous attempt can have left data in the staging memory, so the complete piece is
        // written.
        for (file, positions) in self.files.parts(positions_of(&self.memory, piece)) {
            for part in self.staging.parts_of_whole_file(positions) {
                self.staging.read_part_of_whole_file(file, part)?;
            }
        }
        self.withheld.provide(&self.staging, piece)?;
        self.missing.remove(&piece.start);
        self.memory.declare_provided(piece.size);
        Ok(())
    }

    /// Returns the error for a host that does not report page faults.
    fn cannot_wait(&self, error: Errno) -> MemoryError {
        MemoryError::Host {
            action: "wait for an access to",
            size: self.missing_size(),
            source: io::Error::from(error),
        }
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
