//! Validity of the content of guest memory.
//!
//! The memory of a restored guest can be withheld and arrive later, and a thread that accesses a
//! withheld page blocks. If the content is lost, the thread must eventually continue, and finds
//! zeros. These zeros must not reach a disk, a network or a snapshot. A loss is therefore declared
//! before any thread continues. A thread that first reads the data and then finds no declared loss
//! has read the correct data.
//!
//! The same applies to memory that is mapped from a snapshot file, which can be truncated. Such
//! memory counts as withheld for as long as it is mapped. An attached file is always checked.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_event::Event;
use kiln_units::ByteSize;

use super::{AttachedFile, GuestMemory};
use crate::MemoryError;

/// The location of the content of guest memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryState {
    /// All content is in host memory.
    Resident,
    /// The pages that the guest has not written to are mapped from files.
    Mapped,
    /// Some content has not arrived yet.
    Restoring {
        /// The size of the missing content.
        missing: ByteSize,
    },
}

/// The state of the content.
#[derive(Debug, Default)]
pub(super) struct Content {
    /// Whether content may be missing or lost. The common case is that it is not, and this check
    /// requires no lock.
    is_withheld: AtomicBool,
    /// The size of the content that has not arrived yet, in bytes. All accesses are relaxed: only
    /// one thread at a time changes the size, and a reader that finds an earlier size waits in
    /// vain, but never uses missing content.
    missing: AtomicU64,
    /// The cause of a loss.
    loss: Mutex<Option<Arc<MemoryError>>>,
    /// The event to signal when a file is lost. This value keeps the event open.
    signal: Mutex<Option<Arc<Event>>>,
}

impl GuestMemory {
    /// Records that some of the memory is withheld. It must be called before the first access.
    pub fn declare_withheld(&self) {
        self.shared
            .content
            .is_withheld
            .store(true, Ordering::Release);
    }

    /// Records that content of this size has not arrived yet and is withheld until then. It must be
    /// called before the first access.
    pub fn declare_missing(&self, size: ByteSize) {
        let missing = &self.shared.content.missing;
        missing.store(size.as_u64(), Ordering::Relaxed);
        self.declare_withheld();
    }

    /// Records that content of this size has arrived. Only the provider of the content calls this
    /// method, and [`Self::declare_complete`] after the last part.
    pub fn declare_provided(&self, size: ByteSize) {
        let missing = &self.shared.content.missing;
        let rest = missing.load(Ordering::Relaxed);
        missing.store(rest.saturating_sub(size.as_u64()), Ordering::Relaxed);
    }

    /// Records that all missing content has arrived. An earlier loss remains, because it can be one
    /// of an attached file, which was never missing.
    pub fn declare_complete(&self) {
        self.shared.sizes.forget();
        let content = &self.shared.content;
        content.missing.store(0, Ordering::Relaxed);
        // `declare_lost` sets the flag after it has released this lock.
        let loss = self.loss();
        if loss.is_none() {
            content.is_withheld.store(false, Ordering::Release);
        }
    }

    /// Returns the location of the content.
    #[must_use]
    pub fn state(&self) -> MemoryState {
        if !self.is_withheld() {
            return MemoryState::Resident;
        }
        let mut regions = self.shared.regions.iter();
        match self.shared.content.missing.load(Ordering::Relaxed) {
            0 if regions.any(|region| region.mapping.is_watched()) => MemoryState::Mapped,
            // The last part has just arrived.
            0 => MemoryState::Resident,
            missing => MemoryState::Restoring {
                missing: ByteSize::from_bytes(missing),
            },
        }
    }

    /// Records that the previous content is no longer needed, including a loss of it.
    pub fn declare_whole(&self) {
        for region in &self.shared.regions {
            region.mapping.forget_lost_pages();
        }
        self.shared.sizes.forget();
        *self.loss() = None;
        let content = &self.shared.content;
        content.is_withheld.store(false, Ordering::Release);
        content.missing.store(0, Ordering::Relaxed);
    }

    /// Records that content is lost. If it was withheld, this method must be called before the
    /// blocked threads continue.
    pub fn declare_lost(&self, cause: Arc<MemoryError>) {
        *self.loss() = Some(cause);
        // The content of an attached file is never withheld, but its loss must be found too.
        self.declare_withheld();
    }

    /// Checks that all previous reads returned the correct content.
    ///
    /// # Errors
    ///
    /// Fails if content was lost.
    pub fn check_content(&self) -> Result<(), MemoryError> {
        self.files()
            .with(|files| files.iter().try_for_each(AttachedFile::check_content))?;
        if !self.is_withheld() {
            return Ok(());
        }
        let mut regions = self.shared.regions.iter();
        if regions.any(|region| region.mapping.has_lost_pages()) {
            return Err(MemoryError::Lost {
                cause: Arc::new(MemoryError::FileLost),
            });
        }
        let cause = self.loss().clone();
        cause.map_or(Ok(()), |cause| Err(MemoryError::Lost { cause }))
    }

    /// Sets the event to signal when a mapped or attached file becomes unreadable. The receiver
    /// must then call [`Self::check_content`].
    pub fn signal_losses_to(&self, signal: Arc<Event>) {
        for region in &self.shared.regions {
            region.mapping.signal_losses_to(&signal);
        }
        for file in self.attached_files() {
            file.signal_loss_to(&signal);
        }
        let kept = self.shared.content.signal.lock();
        // Every update is a single assignment, so the value is valid even after a panic.
        *kept.unwrap_or_else(PoisonError::into_inner) = Some(signal);
    }

    /// Returns the event that [`Self::signal_losses_to`] has set.
    pub(super) fn loss_signal(&self) -> Option<Arc<Event>> {
        let signal = self.shared.content.signal.lock();
        signal.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Must be called when the kernel failed to access guest memory for the guest or a device.
    /// Returns the cause if a file with guest memory was lost.
    #[must_use]
    pub fn declare_unreadable(&self) -> Option<Arc<MemoryError>> {
        let mut regions = self.shared.regions.iter();
        let cause = if self.is_withheld() && regions.any(|region| region.mapping.is_watched()) {
            MemoryError::FileLost
        } else if self.files().with(<[_]>::is_empty) {
            return None;
        } else {
            MemoryError::AttachedFileLost
        };
        let cause = Arc::new(cause);
        self.declare_lost(Arc::clone(&cause));
        Some(cause)
    }

    /// Returns whether content may be missing or lost.
    pub(crate) fn is_withheld(&self) -> bool {
        self.shared.content.is_withheld.load(Ordering::Acquire)
    }

    /// Locks the cause of a loss, to read or change it.
    fn loss(&self) -> MutexGuard<'_, Option<Arc<MemoryError>>> {
        let loss = self.shared.content.loss.lock();
        // Every update is a single assignment, so the value is valid even after a panic.
        loss.unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use kiln_units::GuestAddress;

    use super::*;
    use crate::{Backing, RamRange};

    /// A vCPU can find that an attached file was lost before the last page of the RAM arrives.
    #[test]
    fn a_loss_remains_after_the_arrival_of_the_last_missing_content() {
        const SIZE: ByteSize = ByteSize::from_mib(2);
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: SIZE,
        };
        let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
        memory.declare_missing(SIZE);
        memory.declare_lost(Arc::new(MemoryError::AttachedFileLost));
        memory.declare_provided(SIZE);
        memory.declare_complete();
        memory.check_content().unwrap_err();
        assert_eq!(memory.state(), MemoryState::Resident);

        // The next guest after a reboot does not need the content.
        memory.declare_whole();
        memory.check_content().unwrap();

        memory.declare_missing(SIZE);
        memory.declare_provided(SIZE);
        memory.declare_complete();
        memory.check_content().unwrap();
        assert!(!memory.is_withheld());
    }
}
