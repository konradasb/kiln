//! The requests to the loader thread after the first load.
//!
//! The thread performs the requests in order. A later request therefore ends the read-ahead for a
//! restored guest, which could delay the request.

use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use kiln_block::DiskWriter;
use kiln_migration::GuestState;
use kiln_units::GuestAddress;

use super::late_files::SharedFiles;
use super::{Loader, has_ended};
use crate::machine::MachineError;
use crate::machine::layer_merge::LayerMergeJob;
use crate::machine::working_set::ReadAhead;
use crate::migration::UnreleasedVm;
use crate::snapshot::{MemoryPass, SnapshotJob};

/// The end of the requests to the loader thread at some point in time. The thread completes them
/// even if the [`Loader`] is dropped before.
#[derive(Debug)]
#[must_use = "the requests may still be in progress"]
struct EndOfRequests(Receiver<()>);

impl EndOfRequests {
    /// Waits until the thread has completed the requests.
    ///
    /// # Errors
    ///
    /// Fails if the thread has ended before.
    fn wait(self) -> Result<(), MachineError> {
        self.0.recv().map_err(|_| has_ended())
    }
}

/// The end of writes to the files of disks.
#[derive(Debug)]
#[must_use = "the writes may still be in progress, or fail"]
pub(in crate::machine) struct EndOfWrites(Receiver<Vec<io::Result<()>>>);

impl EndOfWrites {
    /// Waits for the result of each writer, in the order of the request.
    ///
    /// # Errors
    ///
    /// Fails if the thread has ended before.
    pub(in crate::machine) fn wait(self) -> Result<Vec<io::Result<()>>, MachineError> {
        self.0.recv().map_err(|_| has_ended())
    }
}

/// A request to the loader thread.
pub(super) enum Request {
    /// Clears the memory, and returns it to the host.
    Clear,
    /// Clears the memory, and loads all files again, for a guest with this number of vCPUs.
    LoadAgain(u32),
    /// Reports that all previous requests are complete.
    Report(Sender<()>),
    /// Writes the unwritten data of disks to their files, and reports the results.
    WriteDisks(Vec<DiskWriter>, Sender<Vec<io::Result<()>>>),
    /// Does the same for disks that the guest has ejected, and sends an event at the end.
    WriteEjectedDisks(Vec<DiskWriter>),
    /// Copies memory for a snapshot while the guest is running.
    CopyMemory(MemoryPass),
    /// Writes a snapshot.
    Save(Box<SnapshotJob>),
    /// Merges layers of a disk into a file.
    MergeLayers(LayerMergeJob),
    /// Releases a VM to the destination of its migration.
    HandOver(UnreleasedVm, GuestState),
    /// Reads the working set ahead of the guest.
    ReadAhead(Arc<ReadAhead>),
    /// Suspends the repair of huge pages, and reports that all previous requests are complete.
    PrepareFork(Sender<()>),
    /// Repairs the memory at these addresses, which consisted of huge pages at a fork.
    RepairHugePages(Vec<GuestAddress>),
    /// Closes files at the end of the machine.
    Close(SharedFiles),
}

impl Loader {
    /// Requests the return of all guest memory to the host. No vCPU may run until the files have
    /// been loaded again.
    pub(in crate::machine) fn clear_memory(&self) {
        self.ask(Request::Clear);
    }

    /// Requests a new load of all files, for a guest with this number of vCPUs. The vCPUs must be
    /// paused until [`Self::wait`] returns.
    pub(in crate::machine) fn load_again(&self, vcpu_count: u32) {
        self.ask(Request::LoadAgain(vcpu_count));
    }

    /// Waits until the thread has completed all requests.
    ///
    /// # Errors
    ///
    /// Fails if the thread has ended.
    pub(in crate::machine) fn wait_until_idle(&self) -> Result<(), MachineError> {
        self.end_of_requests().wait()
    }

    /// Requests that the unwritten data of disks is written to their files. The devices must be at
    /// rest until the returned end.
    pub(in crate::machine) fn write_disks(&self, writers: Vec<DiskWriter>) -> EndOfWrites {
        let (sender, results) = channel();
        self.ask(Request::WriteDisks(writers, sender));
        EndOfWrites(results)
    }

    /// Requests that the unwritten data of ejected disks is written to their files. An event
    /// reports the end. After an error, the disks still have unwritten data.
    pub(in crate::machine) fn write_ejected_disks(&self, writers: Vec<DiskWriter>) {
        self.ask(Request::WriteEjectedDisks(writers));
    }

    /// Requests that pages are read ahead of the guest. The next request ends this work.
    pub(in crate::machine) fn read_ahead(&mut self, read_ahead: Arc<ReadAhead>) {
        self.ask(Request::ReadAhead(Arc::clone(&read_ahead)));
        self.read_ahead = Some(read_ahead);
    }

    /// Brings the thread to rest until [`Self::end_fork`]. The thread must already have completed
    /// all requests, but it may be repairing huge pages after an earlier fork.
    ///
    /// # Errors
    ///
    /// Fails if the thread has ended.
    pub(in crate::machine) fn begin_fork(&mut self) -> Result<(), MachineError> {
        if !self.is_repairing {
            return Ok(());
        }
        let (sender, is_at_rest) = channel();
        self.ask(Request::PrepareFork(sender));
        is_at_rest.recv().map_err(|_| has_ended())?;
        self.is_repairing = false;
        Ok(())
    }

    /// Requests the repair of all huge pages that a fork causes to be split. `huge_pages` are the
    /// addresses of the huge pages before the fork.
    pub(in crate::machine) fn end_fork(&mut self, huge_pages: Vec<GuestAddress>) {
        self.ask(Request::RepairHugePages(huge_pages));
        self.is_repairing = true;
    }

    /// Requests a copy of memory for a snapshot while the guest is running. An event reports the
    /// result.
    pub(in crate::machine) fn copy_memory(&self, pass: MemoryPass) {
        self.ask(Request::CopyMemory(pass));
    }

    /// Requests a snapshot. An event reports the result.
    pub(in crate::machine) fn save(&self, job: SnapshotJob) {
        self.ask(Request::Save(Box::new(job)));
    }

    /// Requests a merge of disk layers. An event reports the result.
    pub(in crate::machine) fn merge_layers(&self, job: LayerMergeJob) {
        self.ask(Request::MergeLayers(job));
    }

    /// Requests the release of a VM to the destination of its migration. An event reports the
    /// result.
    pub(in crate::machine) fn hand_over(&self, vm: UnreleasedVm, guest: GuestState) {
        self.ask(Request::HandOver(vm, guest));
    }

    /// Returns the end of all requests so far.
    fn end_of_requests(&self) -> EndOfRequests {
        let (sender, is_idle) = channel();
        self.ask(Request::Report(sender));
        EndOfRequests(is_idle)
    }

    /// Sends a request to the thread.
    fn ask(&self, request: Request) {
        if let Some(read_ahead) = &self.read_ahead {
            read_ahead.abandon();
        }
        self.go_on();
        // This fails only if the thread has ended, which the methods that wait for it report.
        let _ = self.requests.send((kiln_trace::current(), request));
    }
}
