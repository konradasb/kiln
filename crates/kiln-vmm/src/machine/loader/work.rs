//! The work of the loader thread: the first load, and then the requests.

use std::io;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use kiln_block::DiskWriter;
use kiln_boot::{BootError, BootPlan, EntryState, PreparedGuest, WithheldImages};
use kiln_confinement::{Confinement, ThreadKind};
use kiln_hypervisor::Vm;
use kiln_memory::{GuestMemory, JointSync, RamRange};
use kiln_trace::{TraceContext, enter, in_span, try_in_span};

use super::boot_files::{Allocation, BootFiles, withhold};
use super::huge_page_repair::HugePageRepair;
use super::start::{Start, release_program_memory};
use super::{Confined, KernelCheck, Request};
use crate::MachineEvent;
use crate::events::EventSender;
use crate::machine::MachineError;
use crate::migration::UnreleasedVm;
use crate::snapshot::{Saved, SnapshotJob, Written};
use crate::system::Placement;

/// The remaining work for a guest that can already run.
struct RunnableGuest<'file> {
    /// The images that are not loaded yet.
    images: Option<WithheldImages<'file>>,
    /// The memory that the kernel uses first.
    early_memory: Vec<RamRange>,
}

/// The state of the thread.
pub(super) struct Work {
    /// The boot files, or `None` if a restored guest has none on this host.
    pub(super) files: Option<Arc<BootFiles>>,
    /// The guest memory.
    pub(super) memory: GuestMemory,
    /// The CPU on which this thread wakes up.
    pub(super) placement: Arc<Placement>,
    /// The channel for the entry state.
    pub(super) entry: Sender<Result<EntryState, MachineError>>,
    /// The receiver of errors after the guest can run.
    pub(super) events: EventSender,
}

impl Work {
    /// Waits at the gate, and loads the files for the first time, into memory that this method adds
    /// to the VM. Unless the caller has checked the kernel, the entry state is sent after the
    /// check. The confinement is reported when the guest can run.
    pub(super) fn load(
        &self,
        vm: Arc<dyn Vm>,
        kernel_check: KernelCheck,
        gate: Receiver<()>,
        is_confined: &Sender<Confined>,
    ) {
        if gate.recv().is_err() {
            // The machine has been dropped.
            return;
        }
        drop(gate);
        // A confined thread cannot open this file.
        self.memory.open_page_table();
        let files = self.files();
        let plan = files.and_then(|files| {
            let plan = try_in_span("boot_files.check", || files.plan(&self.memory))?;
            Ok((files, plan))
        });
        let (files, plan) = match plan {
            Ok(plan) => plan,
            Err(error) => {
                match kernel_check {
                    // The file has changed since the check.
                    KernelCheck::ByCaller => {
                        let _ = is_confined.send(Err(error));
                    }
                    KernelCheck::ByLoader => self.answer(Err(error)),
                }
                return;
            }
        };
        if kernel_check == KernelCheck::ByLoader {
            self.answer(Ok(plan.entry()));
        }
        // There is no receiver if the creation of the machine has failed.
        let guest = try_in_span("boot_files.prepare", || self.make_runnable(vm, files, plan));
        let guest = match guest {
            Ok(guest) => {
                let _ = is_confined.send(Ok(()));
                guest
            }
            Err(error) => {
                let _ = is_confined.send(Err(error));
                return;
            }
        };
        let mut left_out = Vec::new();
        if let Some(mut images) = guest.images {
            match try_in_span("boot_files.load", || images.load()) {
                Ok(pieces) => left_out = pieces,
                Err(error) => {
                    // Accesses of the guest wait until `images` is dropped, so this event precedes
                    // their effects.
                    let source = BootError::from(error);
                    self.events.send(MachineEvent::LoadFailed { source });
                    return;
                }
            }
        }
        self.touch(&kiln_boot::without(&guest.early_memory, &left_out));
    }

    /// Performs all work that must precede the start of the guest, and confines the thread.
    fn make_runnable<'file>(
        &self,
        vm: Arc<dyn Vm>,
        files: &BootFiles,
        plan: BootPlan<'file>,
    ) -> Result<RunnableGuest<'file>, MachineError> {
        let PreparedGuest {
            images,
            early_memory,
        } = files.write(plan, &self.memory, files.vcpu_count())?;
        let withheld = withhold(&images, &self.memory, files.allocation())?;
        // This call often waits for about 2 ms in a new VM (decision 0150), so it is the last one.
        vm.add_memory(&self.memory)?;
        // A confined thread must not drop the last reference to the VM.
        drop(vm);
        confine()?;
        // The file may come from a tenant, so only the confined thread decompresses it.
        if images.has_compressed_kernel() {
            images.load(&self.memory)?;
        }
        Ok(RunnableGuest {
            images: withheld,
            early_memory,
        })
    }

    /// Processes requests until the channel is closed. Ends the start when its time is over.
    pub(super) fn serve(
        &self,
        requests: &Receiver<(Option<TraceContext>, Request)>,
        mut start: Option<Start>,
    ) {
        let mut repair: Option<HugePageRepair> = None;
        let mut joint_sync = JointSync::default();
        loop {
            let now = Instant::now();
            let end = start.as_ref().map(|start| start.end);
            let next_step = repair.as_ref().and_then(HugePageRepair::next_step);
            let limit = match end.into_iter().chain(next_step).min() {
                Some(time) => time.saturating_duration_since(now),
                None => Duration::MAX,
            };
            let (trace, request) = match requests.recv_timeout(limit) {
                Ok((trace, request)) => (trace, Ok(request)),
                Err(error) => (None, Err(error)),
            };
            self.placement.release();
            let _entered = enter(trace);
            if request.is_err() {
                let now = Instant::now();
                let is_last = matches!(request, Err(RecvTimeoutError::Disconnected));
                if start.take_if(|start| is_last || start.end <= now).is_some() {
                    release_program_memory();
                }
                if let Some(due) = repair.take_if(|repair| repair.is_due(now)) {
                    repair = due.step(&self.memory);
                }
            }
            match request {
                Ok(request) => self.perform(request, &mut repair, &mut joint_sync),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Performs a request. `repair` is the repair of huge pages after a fork, if there is one. All
    /// passes of a live copy and the snapshot after them use the same `joint_sync`.
    fn perform(
        &self,
        request: Request,
        repair: &mut Option<HugePageRepair>,
        joint_sync: &mut JointSync,
    ) {
        match request {
            Request::Clear => {
                if let Err(error) = self.memory.clear() {
                    log::warn!("cannot release the memory of a stopped VM: {error}");
                }
            }
            Request::LoadAgain(vcpu_count) => self.load_again(vcpu_count),
            Request::Report(sender) => {
                // There is no receiver if the machine has been dropped.
                let _ = sender.send(());
            }
            Request::WriteDisks(writers, results) => {
                // There is no receiver if the machine has been dropped.
                let _ = results.send(write_disks(&writers));
            }
            Request::WriteEjectedDisks(writers) => {
                // The removal of a disk repeats a failed write, and reports the result.
                let _ = write_disks(&writers);
                self.events.send(MachineEvent::EjectedDisksWritten);
            }
            Request::CopyMemory(pass) => {
                let id = pass.id;
                let result = try_in_span("snapshot.copy_memory", || {
                    pass.write(&self.events, joint_sync)
                });
                self.events.send(MachineEvent::MemoryCopied { id, result });
            }
            Request::Save(job) => {
                self.save(*job, joint_sync);
                // The release takes time. Nothing waits for this thread after the event.
                *joint_sync = JointSync::default();
            }
            Request::MergeLayers(job) => {
                let result = try_in_span("disk.merge_layers", || job.write());
                self.events.send(MachineEvent::SnapshotEnded {
                    id: job.id,
                    result: result.map(Saved::Layers),
                });
            }
            Request::HandOver(UnreleasedVm { description, vm }, guest) => {
                let handover = in_span("migration.hand_over", || vm.hand_over(guest));
                self.events.send(MachineEvent::VmHandedOver {
                    description,
                    handover,
                });
            }
            Request::ReadAhead(read_ahead) => {
                let count = in_span("memory.read_ahead", || read_ahead.read(&self.memory));
                log::debug!("{count} ranges of the working set were read ahead");
            }
            Request::PrepareFork(sender) => {
                if let Some(repair) = repair {
                    repair.suspend();
                }
                // There is no receiver if the machine has been dropped.
                let _ = sender.send(());
            }
            Request::RepairHugePages(huge_pages) => {
                *repair = HugePageRepair::after_fork(huge_pages, repair.take());
            }
            Request::Close(files) => files.close(),
        }
    }

    /// Writes a snapshot, and reports the result.
    fn save(&self, job: SnapshotJob, joint_sync: &mut JointSync) {
        let id = job.id();
        let written = try_in_span(job.span_name(), || job.write(&self.events, joint_sync));
        self.events.send(match written {
            Ok(Written::Sent(description, vm)) => {
                MachineEvent::VmSent(UnreleasedVm { description, vm })
            }
            Ok(Written::Complete(saved)) => MachineEvent::SnapshotEnded {
                id,
                result: Ok(saved),
            },
            Err(error) => MachineEvent::SnapshotEnded {
                id,
                result: Err(error),
            },
        });
    }

    /// Loads all files again, and then sends the entry state. The guest cannot run during this
    /// load, because a confined thread cannot open the file that is necessary to intercept page
    /// faults.
    fn load_again(&self, vcpu_count: u32) {
        let load = || {
            self.memory.clear()?;
            let files = self.files()?;
            let plan = files.plan(&self.memory)?;
            let entry = plan.entry();
            let guest = files.write(plan, &self.memory, vcpu_count)?;
            guest.images.load(&self.memory)?;
            if files.allocation() == Allocation::Complete {
                // A confined thread cannot start others.
                self.memory.allocate_all(NonZeroUsize::MIN)?;
            }
            Ok((entry, guest.early_memory))
        };
        match load() {
            Ok((entry, early_memory)) => {
                self.answer(Ok(entry));
                self.touch(&early_memory);
            }
            Err(error) => self.answer(Err(error)),
        }
    }

    /// Returns the boot files.
    fn files(&self) -> Result<&BootFiles, MachineError> {
        self.files.as_deref().ok_or(MachineError::BootFilesGone)
    }

    /// Reports whether the guest can run.
    fn answer(&self, entry: Result<EntryState, MachineError>) {
        // There is no receiver if the creation of the machine has failed.
        let _ = self.entry.send(entry);
    }

    /// Allocates host memory for these ranges.
    fn touch(&self, ranges: &[RamRange]) {
        for range in ranges {
            if let Err(error) = self.memory.touch(*range) {
                log::debug!("cannot allocate guest memory in advance: {error}");
            }
        }
    }
}

/// Writes the unwritten data of disks to their files. Returns the result for each disk.
fn write_disks(writers: &[DiskWriter]) -> Vec<io::Result<()>> {
    let results = writers.iter().map(|writer| writer.write(|| true));
    results.collect()
}

/// Limits this thread to the operations that are necessary to load open files.
pub(super) fn confine() -> Result<(), MachineError> {
    Confinement::new(ThreadKind::Loader)
        .and_then(|confinement| confinement.apply())
        .map_err(|error| MachineError::exhausted("to confine a thread")(error.into()))
}
