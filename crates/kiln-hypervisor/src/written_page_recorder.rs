//! The trait for the record of the pages that a guest writes.
//!
//! Incremental snapshots, live migration and the return of free memory to the host require it.

use std::fmt::Debug;

use kiln_memory::WrittenRange;

use crate::HypervisorError;

/// Records the pages that the guest writes. This is an optional part of a [`Vm`](crate::Vm).
pub trait WrittenPageRecorder: Debug + Send + Sync {
    /// Starts recording the pages of RAM that the guest writes.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn track_written_pages(&self) -> Result<(), HypervisorError>;

    /// Stops the recording, and discards the recorded pages.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn stop_tracking_written_pages(&self) -> Result<(), HypervisorError>;

    /// Returns the pages that the guest has written since the previous call, and clears the record.
    /// The result can include pages that the guest has only read, because a hypervisor can
    /// record a page when it becomes writable for the guest.
    ///
    /// The result does not include writes by Kiln, which
    /// [`GuestMemory::take_written_pages`](kiln_memory::GuestMemory::take_written_pages) returns.
    ///
    /// # Errors
    ///
    /// Fails if the recording is not active.
    fn take_written_pages(&self) -> Result<Vec<WrittenRange>, HypervisorError>;
}
