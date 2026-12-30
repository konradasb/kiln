//! The loader thread, which loads the boot files into the guest memory.
//!
//! Loading would dominate the start time of a guest. The thread therefore works in parallel with
//! the assembly of the machine, and the guest starts before all files are loaded: a vCPU that
//! accesses a missing page waits for it. On hosts without support for this, the guest starts after
//! the load.
//!
//! The thread then touches the memory that the kernel uses first, so that no vCPU waits for the
//! host to clear it.
//!
//! When the guest has probably booted, the thread releases the memory of the program code.
//!
//! The thread exists as long as the machine, and loads the files again for a reboot. It keeps the
//! files open, because a confined process cannot open them again. The thread also writes the memory
//! for snapshots, merged disk layers, and the unwritten data of the disks at a power-off.
//!
//! After a fork, the thread repairs the huge pages of the parent in its free time.
//!
//! The memory of a restored guest already contains the boot files. The thread then only does the
//! later work, and first reads the working set, if it is known. The boot files may no longer exist;
//! they are necessary only for a reboot.

mod boot_files;
mod huge_page_repair;
mod late_files;
mod start;
mod work;

use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use kiln_block::DiskWriter;
use kiln_boot::EntryState;
use kiln_hypervisor::Vm;
use kiln_memory::GuestMemory;
use kiln_migration::GuestState;
use kiln_thread::IdleThread;
use kiln_trace::{TraceContext, enter, try_in_span};
use kiln_units::GuestAddress;

pub(super) use boot_files::BootFiles;
pub(super) use late_files::LateFiles;
pub(super) use start::Start;

use super::MachineError;
use super::layer_merge::LayerMergeJob;
use super::working_set::ReadAhead;
use crate::events::EventSender;
use crate::migration::UnreleasedVm;
use crate::prepared_threads::start_thread;
use crate::snapshot::{MemoryPass, SnapshotJob};
use crate::system::{self, Placement};
use late_files::SharedFiles;
use work::{Work, confine};

/// The thread that checks the kernel before the first load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KernelCheck {
    /// The thread that creates the machine. A client waits for this thread, and the check takes
    /// less time than waking another one.
    ByCaller,
    /// The loader thread, while the machine is assembled.
    ByLoader,
}

/// The handle of the loader thread.
pub(super) struct Loader {
    /// The channel for requests, with the trace to which each one belongs. The thread ends when
    /// this sender is dropped.
    requests: Sender<(Option<TraceContext>, Request)>,
    /// The gate at which the thread waits before it loads the files.
    go_on: Sender<()>,
    /// The thread that checks the kernel before the first load.
    kernel_check: KernelCheck,
    /// The channel for the entry state of the guest.
    entry: Receiver<Result<EntryState, MachineError>>,
    /// The boot files, or `None` if a restored guest has none on this host.
    files: Option<Arc<BootFiles>>,
    /// The pages to read ahead for a restored guest, until the next request.
    read_ahead: Option<Arc<ReadAhead>>,
    /// The CPU on which the thread wakes up.
    placement: Arc<Placement>,
    /// Whether the thread may be repairing huge pages after a fork.
    is_repairing: bool,
    /// The channel for the result of the confinement, until it has succeeded.
    is_confined: Option<Receiver<Confined>>,
    /// The files that the thread closes when this value is dropped, if there are any.
    late_files: Option<SharedFiles>,
    /// The end of the thread. This field is dropped last, after the senders above, because the
    /// thread ends only without them.
    _end: ThreadEnd,
}

/// Waits on drop until the thread has ended, if the next VM may need a part of the guest memory:
/// reserved pages, or the locked images of pmem devices. The thread owns the memory too. With other
/// memory, nothing waits for the thread, unless a process can have only one VM: the thread also
/// owns the VM.
struct ThreadEnd {
    /// The thread, until the drop.
    thread: Option<JoinHandle<()>>,
    /// The guest memory.
    memory: GuestMemory,
}

impl Drop for ThreadEnd {
    fn drop(&mut self) {
        let is_awaited = system::HAS_ONE_VM_PER_PROCESS
            || self.memory.has_reserved_pages()
            || self.memory.has_attached_files();
        if is_awaited && let Some(thread) = self.thread.take() {
            // A panic of the thread has already been reported.
            let _ = thread.join();
        }
    }
}

/// The end of the requests to the loader thread at some point in time. The thread completes them
/// even if the [`Loader`] is dropped before.
#[derive(Debug)]
#[must_use = "the requests may still be in progress"]
pub(super) struct EndOfRequests(Receiver<()>);

impl EndOfRequests {
    /// Waits until the thread has completed the requests.
    ///
    /// # Errors
    ///
    /// Fails if the thread has ended before.
    pub(super) fn wait(self) -> Result<(), MachineError> {
        self.0.recv().map_err(|_| has_ended())
    }
}

/// A request to the loader thread.
enum Request {
    /// Clears the memory, and returns it to the host.
    Clear,
    /// Clears the memory, and loads all files again, for a guest with this number of vCPUs.
    LoadAgain(u32),
    /// Reports that all previous requests are complete.
    Report(Sender<()>),
    /// Writes the unwritten data of disks to their files.
    WriteDisks(Vec<DiskWriter>),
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
    /// Starts to load the boot files of a spec. The memory must contain only zeros, and the thread
    /// adds it to `vm`. `events` receives an error that occurs after the guest can run.
    ///
    /// `idle` is an idle thread to use, if there is one. It exists only in a process that serves
    /// requests. In this case, the caller checks the kernel with [`Self::check_kernel`], and the
    /// thread waits for a call of [`Self::go_on`], because the response to the client is more
    /// urgent.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(super) fn start(
        files: BootFiles,
        memory: GuestMemory,
        vm: Arc<dyn Vm>,
        events: EventSender,
        idle: Option<IdleThread>,
    ) -> Result<Self, MachineError> {
        let files = Some(Arc::new(files));
        let kernel_check = if idle.is_some() {
            KernelCheck::ByCaller
        } else {
            KernelCheck::ByLoader
        };
        let mut loader = Self::spawn(
            idle,
            files,
            memory,
            events,
            Some(Start::begin()),
            move |work, gate, is_confined| {
                work.load(vm, kernel_check, gate, &is_confined);
            },
        )?;
        loader.kernel_check = kernel_check;
        if kernel_check == KernelCheck::ByLoader {
            loader.go_on();
        }
        Ok(loader)
    }

    /// Starts a thread without a load, for a restored guest. Without `files`, the guest cannot
    /// reboot. `start` is `None` in a forked process. The guest may run after
    /// [`Self::wait_until_confined`] has returned.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(super) fn start_idle(
        files: Option<Arc<BootFiles>>,
        memory: GuestMemory,
        events: EventSender,
        start: Option<Start>,
    ) -> Result<Self, MachineError> {
        Self::spawn(
            None,
            files,
            memory,
            events,
            start,
            |_, gate, is_confined| {
                drop(gate);
                // There is no receiver if the creation of the machine has failed.
                let _ = is_confined.send(confine());
            },
        )
    }

    /// Starts the thread. It calls `begin` before it processes requests. `begin` must drop the
    /// receiver of the gate, in which each later call of [`Self::go_on`] would leave a message.
    fn spawn(
        idle: Option<IdleThread>,
        files: Option<Arc<BootFiles>>,
        memory: GuestMemory,
        events: EventSender,
        start: Option<Start>,
        begin: impl FnOnce(&Work, Receiver<()>, Sender<Confined>) + Send + 'static,
    ) -> Result<Self, MachineError> {
        let (requests, request_receiver) = channel();
        let (entry_sender, entry) = channel();
        let (confined_sender, is_confined) = channel();
        let (go_on, gate) = channel();
        let placement = Arc::new(Placement::default());
        let work = Work {
            placement: Arc::clone(&placement),
            files: files.clone(),
            memory: memory.clone(),
            entry: entry_sender,
            events,
        };
        let trace = kiln_trace::current();
        let work = move || {
            work.placement.of_this_thread();
            {
                let _entered = enter(trace);
                begin(&work, gate, confined_sender);
            }
            work.serve(&request_receiver, start);
        };
        let thread = start_thread(idle, "loader", work);
        let thread = thread.map_err(MachineError::exhausted("to start a thread"))?;
        Ok(Self {
            requests,
            go_on,
            kernel_check: KernelCheck::ByLoader,
            entry,
            files,
            read_ahead: None,
            placement,
            is_repairing: false,
            is_confined: Some(is_confined),
            late_files: None,
            _end: ThreadEnd {
                thread: Some(thread),
                memory,
            },
        })
    }

    /// Returns whether the thread loads the files only after a call of [`Self::check_kernel`].
    pub(super) fn leaves_check_to_caller(&self) -> bool {
        self.kernel_check == KernelCheck::ByCaller
    }

    /// Checks the kernel for the first load into `memory`, or waits until the thread has done so.
    /// Returns the entry state of the first vCPU.
    ///
    /// # Errors
    ///
    /// Fails if the kernel file is invalid, or if the guest memory is too small.
    pub(super) fn check_kernel(&self, memory: &GuestMemory) -> Result<EntryState, MachineError> {
        match self.kernel_check {
            KernelCheck::ByCaller => try_in_span("boot_files.check", || {
                let files = self.files.as_ref().ok_or(MachineError::BootFilesGone)?;
                Ok(files.plan(memory)?.entry())
            }),
            KernelCheck::ByLoader => self.wait(),
        }
    }

    /// Allows the thread to load the files. This work competes with other threads for CPUs and for
    /// the lock of the address space.
    pub(super) fn go_on(&self) {
        // This fails only if the thread has already passed the gate.
        let _ = self.go_on.send(());
    }

    /// Waits until the thread is confined. No guest may run earlier. When this method returns, the
    /// pages of the boot files are either loaded, or accesses to them wait.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot confine the thread, or if a boot file cannot be read.
    pub(super) fn wait_until_confined(&mut self) -> Result<(), MachineError> {
        self.go_on();
        if let Some(is_confined) = &self.is_confined {
            is_confined.recv().map_err(|_| has_ended())??;
        }
        // After a failure, the receiver stays, so later calls fail too.
        self.is_confined = None;
        Ok(())
    }

    /// Lets the thread wake up for the next request on the CPU of the calling thread, which should
    /// go to sleep soon after that request. The calling thread must not be confined.
    pub(super) fn wake_up_here(&self) {
        self.placement.keep_here();
    }

    /// Returns the boot files, unless they do not exist on this host.
    pub(super) fn files(&self) -> Option<&Arc<BootFiles>> {
        self.files.as_ref()
    }

    /// Requests the return of all guest memory to the host. No vCPU may run until the files have
    /// been loaded again.
    pub(super) fn clear_memory(&self) {
        self.ask(Request::Clear);
    }

    /// Requests a new load of all files, for a guest with this number of vCPUs. The vCPUs must be
    /// paused until [`Self::wait`] returns.
    pub(super) fn load_again(&self, vcpu_count: u32) {
        self.ask(Request::LoadAgain(vcpu_count));
    }

    /// Waits until the thread has completed all requests.
    ///
    /// # Errors
    ///
    /// Fails if the thread has ended.
    pub(super) fn wait_until_idle(&self) -> Result<(), MachineError> {
        self.end_of_requests().wait()
    }

    /// Requests that the unwritten data of disks is written to their files. The devices must be at
    /// rest until the returned end.
    pub(super) fn write_disks(&self, writers: Vec<DiskWriter>) -> EndOfRequests {
        self.ask(Request::WriteDisks(writers));
        self.end_of_requests()
    }

    /// Requests that the unwritten data of ejected disks is written to their files. An event
    /// reports the end.
    pub(super) fn write_ejected_disks(&self, writers: Vec<DiskWriter>) {
        self.ask(Request::WriteEjectedDisks(writers));
    }

    /// Requests that pages are read ahead of the guest. The next request ends this work.
    pub(super) fn read_ahead(&mut self, read_ahead: Arc<ReadAhead>) {
        self.ask(Request::ReadAhead(Arc::clone(&read_ahead)));
        self.read_ahead = Some(read_ahead);
    }

    /// Brings the thread to rest until [`Self::end_fork`]. The thread must already have completed
    /// all requests, but it may be repairing huge pages after an earlier fork.
    ///
    /// # Errors
    ///
    /// Fails if the thread has ended.
    pub(super) fn begin_fork(&mut self) -> Result<(), MachineError> {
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
    pub(super) fn end_fork(&mut self, huge_pages: Vec<GuestAddress>) {
        self.ask(Request::RepairHugePages(huge_pages));
        self.is_repairing = true;
    }

    /// Requests a copy of memory for a snapshot while the guest is running. An event reports the
    /// result.
    pub(super) fn copy_memory(&self, pass: MemoryPass) {
        self.ask(Request::CopyMemory(pass));
    }

    /// Requests a snapshot. An event reports the result.
    pub(super) fn save(&self, job: SnapshotJob) {
        self.ask(Request::Save(Box::new(job)));
    }

    /// Requests a merge of disk layers. An event reports the result.
    pub(super) fn merge_layers(&self, job: LayerMergeJob) {
        self.ask(Request::MergeLayers(job));
    }

    /// Requests the release of a VM to the destination of its migration. An event reports the
    /// result.
    pub(super) fn hand_over(&self, vm: UnreleasedVm, guest: GuestState) {
        self.ask(Request::HandOver(vm, guest));
    }

    /// Lets the thread close these files when this value is dropped.
    pub(super) fn close_at_end(&mut self, files: &LateFiles) {
        self.late_files = Some(files.share());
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

    /// Waits until the kernel has been checked, and returns the entry state of the first vCPU.
    ///
    /// # Errors
    ///
    /// Fails if the kernel file is invalid, or if the guest memory is too small.
    pub(super) fn wait(&self) -> Result<EntryState, MachineError> {
        self.entry.recv().map_err(|_| has_ended())?
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        if let Some(files) = self.late_files.take() {
            // A thread that still waits at the gate ends without the request.
            let _ = self.requests.send((None, Request::Close(files)));
        }
    }
}

/// The result of the confinement.
type Confined = Result<(), MachineError>;

/// Returns the error for a loader thread that has ended.
fn has_ended() -> MachineError {
    let source = io::Error::other("the loader thread has ended");
    MachineError::exhausted("to load the kernel")(source)
}

#[cfg(test)]
mod tests {
    use kiln_memory::{Backing, RamRange};
    use kiln_units::{ByteSize, GuestAddress};

    use super::*;
    use crate::MachineEvent;
    use crate::events::{MachineEvents, machine_events};

    /// Returns a loader without boot files, and the receiver of its events.
    fn idle_loader() -> (Loader, MachineEvents) {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_mib(2),
        };
        let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
        let (events, receiver) = machine_events().unwrap();
        let loader = Loader::start_idle(None, memory, events, None).unwrap();
        (loader, receiver)
    }

    #[test]
    fn the_gate_stores_no_messages_after_the_start() {
        let (mut loader, _events) = idle_loader();
        loader.wait_until_confined().unwrap();
        loader.go_on.send(()).unwrap_err();
    }

    #[test]
    fn requests_complete_after_the_drop_of_the_loader() {
        let (loader, events) = idle_loader();
        loader.write_ejected_disks(Vec::new());
        let end = loader.write_disks(Vec::new());
        drop(loader);
        end.wait().unwrap();
        let event = events.take();
        assert!(matches!(event, Some(MachineEvent::EjectedDisksWritten)));
    }
}
