//! A machine at rest, which can be saved.
//!
//! A pause stops only the vCPUs, so it is short. The devices still process outstanding requests,
//! write to the guest memory and raise interrupts. All of this must end before the state and the
//! memory of a machine are consistent.
//!
//! The order is important for a save and for a restore. The last operations of a device can raise
//! interrupts, and pending interrupts are part of the vCPU state. The vCPUs are therefore saved
//! after all devices are at rest, and restored before the first device resumes.

use std::sync::Arc;

use kiln_memory::GuestMemory;
use kiln_snapshot::SnapshotId;
use kiln_spec::{SavedClock, VmSpec};

use super::address_limit::AddressLimit;
use super::architecture::{self, GuestProcessors, SavedClocks, SavedVcpu, StoppedClocks};
use super::assembly::Assembly;
use super::board::{Board, RestingDevice};
use super::forking::require_helper;
use super::host_files::{DiskOrigin, HostFiles, Servers};
use super::hotplug::EjectedDisks;
use super::loader::{BootFiles, LateFiles, Loader, Start};
use super::memory_changes::MemoryChanges;
use super::memory_layout::{GrownMemory, MemoryLayout};
use super::pager::Pager;
use super::passed_files::PassedFiles;
use super::pmem_files::{addresses_of_images, attach_images};
use super::provisions::{Groundwork, Provisions};
use super::restored_disks::RestoredDisks;
use super::restored_memory::RestoredMemory;
use super::state::MachineState;
use super::vcpu_threads::new_vcpu_threads;
use super::working_set::{EarlyUse, ReadAhead};
use super::{IoDevices, MachineError, Parts, PausedMachine, shares};
use crate::PausedVcpus;
use crate::VcpuActivity;
use crate::events::EventSender;
use crate::open_files::prepare_open_files;
use crate::vcpus::RestoringVcpus;

/// A machine without running vCPUs and without outstanding requests of its devices. Only such a
/// machine has a consistent state.
#[derive(Debug)]
#[must_use = "the devices of the machine stay at rest"]
pub struct RestingMachine {
    /// The vCPUs. They are dropped first, because they use the other parts.
    vcpus: PausedVcpus,
    /// The virtio devices.
    devices: Vec<RestingDevice>,
    /// All other parts.
    pub(super) parts: Parts,
}

impl PausedMachine {
    /// Brings the devices to rest: they complete the outstanding requests, and process no new ones.
    ///
    /// # Errors
    ///
    /// Fails if a device exceeds the time limit, if the host kernel continues to serve a network
    /// card, if the boot files cannot be read, or if a thread of a new machine cannot be started.
    /// The machine is unchanged in these cases.
    pub fn rest(mut self) -> Result<RestingMachine, (Box<Self>, MachineError)> {
        // The boot files of a new guest may not be completely loaded.
        let loaded = self.prepare_to_run();
        let loaded = loaded.and_then(|()| self.parts.loader.wait_until_confined());
        let loaded = loaded.and_then(|()| self.parts.loader.wait_until_idle());
        let loaded = loaded.and_then(|()| Ok(self.vcpus.wait_until_started()?));
        match loaded.and_then(|()| self.parts.rest_devices()) {
            Ok(devices) => {
                if let Err(error) = self.parts.io_devices.release_vhost(&self.parts.spec) {
                    self.parts.board.wake(devices);
                    return Err((Box::new(self), error));
                }
                self.parts.restore_disk_changes();
                Ok(RestingMachine {
                    devices,
                    vcpus: self.vcpus,
                    parts: self.parts,
                })
            }
            Err(error) => Err((Box::new(self), error)),
        }
    }
}

/// The inputs for a machine that has already run.
pub(super) struct Origin {
    /// The machine state.
    pub(super) state: MachineState,
    /// The guest memory.
    pub(super) memory: RestoredMemory,
    /// The time of the clocks after the restore.
    pub(super) clock: SavedClock,
    /// The open files for the spec in the state.
    pub(super) files: HostFiles,
    /// The boot files for a reboot, if they exist on this host.
    pub(super) boot_files: Option<Arc<BootFiles>>,
    /// The resources of the start, to release when the guest has probably started.
    pub(super) start: Option<Start>,
}

impl RestingMachine {
    /// Creates a machine from a saved state. The memory must have its saved contents before the
    /// devices resume, or accesses to it must wait until then. The clocks stop until the guest
    /// runs, and then show the time that `clock` specifies. `disks` contains the disks with data in
    /// snapshots. Each of them needs a new overlay.
    ///
    /// The state is untrusted.
    ///
    /// # Errors
    ///
    /// Fails if the state is invalid, or if this host cannot provide the required resources.
    pub fn restore(
        mut state: MachineState,
        memory: impl Into<RestoredMemory>,
        mut disks: RestoredDisks,
        clock: SavedClock,
        provisions: impl Into<Provisions>,
    ) -> Result<Self, MachineError> {
        state.board.check_hypervisor()?;
        state.spec.validate()?;
        let Provisions {
            terminal,
            groundwork,
            files: passed,
            networks,
        } = provisions.into();
        let mut groundwork = groundwork.map_or_else(|| Groundwork::at_once(&state.spec), Ok)?;
        require_helper(&state.spec)?;
        let host = groundwork.take_host_processor()?;
        architecture::check_saved(&mut state.vcpus, &host)?;
        disks.list_in(&mut state.spec);
        let memory = memory.into();
        let servers = start_servers(&state.spec, &passed, &memory.memory)?;
        groundwork.drop_boot_threads();
        let start = Start::begin();
        let boot_files = BootFiles::open(
            &state.spec,
            &passed,
            state.board.large_bar_window(),
            &*groundwork.hypervisor,
        )
        .inspect_err(|error| log::warn!("the guest cannot reboot: {error}"))
        .ok();
        let disks = DiskOrigin::Saved(disks);
        let mut files = HostFiles::open(
            &state.spec,
            groundwork,
            terminal,
            &disks,
            servers,
            &passed,
            networks,
        )?;
        files.start_workers()?;
        shares::restore_files(&state.spec, &files.devices.shares, &state.shares)?;
        attach_images(
            &state.spec.pmem,
            &files.devices.pmem,
            &state.pmem,
            &memory.memory,
        )?;
        Self::from_origin(Origin {
            files,
            boot_files: boot_files.map(Arc::new),
            state,
            memory,
            clock,
            start: Some(start),
        })
    }

    /// Creates a machine from its open files. This method opens no files.
    pub(super) fn from_origin(origin: Origin) -> Result<Self, MachineError> {
        let Origin {
            state,
            memory,
            clock,
            mut files,
            boot_files,
            start,
        } = origin;
        check_state(&state, &memory.memory)?;
        let MachineState {
            mut spec,
            vcpus,
            clocks,
            board: board_state,
            memory: _,
            shares: _,
            pmem: _,
            resolved,
            vhost_user: back_end_states,
            time_to_deadline_ms: _,
        } = state;
        let snapshot = memory.snapshot;
        prepare_open_files();
        let (sender, events) = files.groundwork.take_events()?;
        let AccessibleMemory {
            memory,
            early_use,
            pager,
            read_ahead,
        } = AccessibleMemory::new(memory, &sender)?;
        let is_forked = start.is_none();
        let mut loader = Loader::start_idle(boot_files, memory.clone(), sender.clone(), start)?;
        let hypervisor = Arc::clone(&files.groundwork.hypervisor);
        let panic_target = files.panic_target.take().map(Arc::new);
        let mut empty = files.groundwork.take_vm()?;
        empty.add_memory(&memory)?;
        empty.vm.add_attached_files(&memory.attached_files())?;
        let mut board = Board::new(empty, memory, &sender, &board_state)?;
        board.complete_vm()?;
        // The vCPU threads set the states in parallel with the creation of the devices.
        let RestoringProcessors {
            processors,
            stopped_clocks,
            vcpus,
        } = RestoringProcessors::start(&spec, &mut board, vcpus, clocks, clock, &sender)?;
        let mut assembly = Assembly::new(&mut spec, board, files, &sender, &board_state)?;
        assembly.io_devices.restore_resolved(resolved);
        assembly
            .io_devices
            .load_back_ends(&spec, &back_end_states)?;
        // The devices write to the memory before they resume, and these writes must be tracked too.
        let snapshot = snapshot.filter(|_| spec.memory.track_changes);
        let changes =
            snapshot.map(|id| track_changes(id, &spec, &assembly.io_devices, &assembly.board));
        let changes = changes.transpose()?;
        let devices = assembly
            .board
            .restore_virtio(assembly.devices, &board_state.virtio)?;
        assembly.board.connect_interrupts()?;
        let vcpus = vcpus.wait()?;
        assembly.board.restore_interrupts(&board_state)?;
        loader.wait_until_confined()?;
        // The control thread of a forked VM is confined already.
        if read_ahead.is_some() && !is_forked {
            loader.wake_up_here();
        }
        Ok(Self {
            vcpus,
            devices,
            parts: Parts {
                spec,
                address_limit: AddressLimit::of_processors(&processors, &*hypervisor),
                processors,
                stopped_clocks: Some(stopped_clocks),
                paused_at: None,
                events,
                sender,
                board: assembly.board,
                io_devices: assembly.io_devices,
                memory_devices: assembly.memory_devices,
                hypervisor,
                loader,
                workers: assembly.workers,
                host_rules: assembly.host_rules,
                addresses: assembly.addresses,
                console: assembly.console,
                late_files: LateFiles::default(),
                panic_target,
                changes,
                earlier_disk_changes: Vec::new(),
                pager,
                read_ahead,
                early_use,
                held_vcpus: Vec::new(),
                ejected_disks: EjectedDisks::default(),
            },
        })
    }

    /// Returns the machine state, which matches the current contents of the memory. It lacks the
    /// states of the back ends of vhost-user devices.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot read the state of a vCPU, or if a file server does not respond.
    pub fn state(&self) -> Result<MachineState, MachineError> {
        let parts = &self.parts;
        // Console input can arrive at any time. An interrupt without a byte in the saved serial
        // port is harmless, but a byte without its interrupt is not. The interrupts are therefore
        // saved last.
        let board = parts.board.state(&self.devices)?;
        // The length is measured first, so that it never exceeds the time that the clocks include.
        let paused = parts.pause_length();
        let now = parts.board.vm.clock()?;
        let (states, clocks) = self.vcpus.states(now)?;
        let clocks = match &parts.stopped_clocks {
            Some(clocks) => clocks.saved.clone(),
            None => SavedClocks::new(&now, &parts.processors, clocks, paused),
        };
        Ok(MachineState {
            spec: parts.spec.clone(),
            vcpus: parts.processors.save(states),
            clocks,
            board,
            memory: GrownMemory::of(parts.board.memory()),
            shares: shares::save_files(&parts.spec, &parts.io_devices.shares)?,
            pmem: addresses_of_images(parts.board.memory()),
            resolved: parts.io_devices.resolved(),
            vhost_user: Vec::new(),
            time_to_deadline_ms: None,
        })
    }

    /// Returns the activity of each vCPU.
    pub(super) fn vcpu_activity(&self) -> Vec<VcpuActivity> {
        self.vcpus.activity()
    }

    /// Returns the guest memory. Nothing writes to it while the machine is at rest.
    #[must_use]
    pub fn memory(&self) -> &GuestMemory {
        self.parts.board.memory()
    }

    /// Tracks changes of the memory from now on. The snapshot must contain all current contents.
    pub(super) fn count_changes_since(&mut self, snapshot: SnapshotId) -> Result<(), MachineError> {
        // The previous changes are no longer valid, even if this method fails.
        self.parts.changes = None;
        let changes = track_changes(
            snapshot,
            &self.parts.spec,
            &self.parts.io_devices,
            &self.parts.board,
        )?;
        self.parts.changes = Some(changes);
        Ok(())
    }

    /// Resumes the devices.
    #[must_use]
    pub fn wake(mut self) -> PausedMachine {
        self.parts.board.wake(self.devices);
        PausedMachine {
            vcpus: self.vcpus,
            parts: self.parts,
        }
    }
}

/// The memory of a restored guest from the first access on.
struct AccessibleMemory {
    /// The memory.
    memory: GuestMemory,
    /// The working set of the guest, if known.
    early_use: EarlyUse,
    /// The pager, if some of the memory is missing.
    pager: Option<Pager>,
    /// The pages to read before their first access.
    read_ahead: Option<Arc<ReadAhead>>,
}

impl AccessibleMemory {
    /// Starts the pager if some of the memory is missing.
    fn new(restored: RestoredMemory, events: &EventSender) -> Result<Self, MachineError> {
        let RestoredMemory {
            memory,
            missing,
            snapshot: _,
            early_use,
        } = restored;
        memory.signal_losses_to(events.signal());
        // The memory can be accessed from now on.
        let pager = missing.map(|missing| Pager::start(missing, events.clone()));
        let pager = pager.transpose()?;
        // A memory server receives the working set itself, and the pages are not available before
        // it sends them.
        let read_ahead = pager.is_none().then(|| early_use.read_ahead(&memory));
        let read_ahead = read_ahead.flatten().map(Arc::new);
        Ok(Self {
            memory,
            early_use,
            pager,
            read_ahead,
        })
    }
}

/// The processors of a guest while the vCPU threads restore their states.
struct RestoringProcessors {
    /// The processors, as the guest knows them.
    processors: GuestProcessors,
    /// The saved clocks, until the guest runs.
    stopped_clocks: StoppedClocks,
    /// The vCPUs.
    vcpus: RestoringVcpus,
}

impl RestoringProcessors {
    /// Creates the vCPUs, and starts their threads. `clock` is the time of the clocks after the
    /// restore.
    fn start(
        spec: &VmSpec,
        board: &mut Board,
        saved: Vec<SavedVcpu>,
        clocks: SavedClocks,
        clock: SavedClock,
        events: &EventSender,
    ) -> Result<Self, MachineError> {
        let (vcpus, processors) = GuestProcessors::create_again(board, &saved, &clocks)?;
        let states: Vec<_> = saved.into_iter().map(|vcpu| vcpu.state).collect();
        let stopped_clocks = StoppedClocks::new(clocks, clock, &states);
        let vcpus = new_vcpu_threads(spec, None, vcpus, board, events.clone())?
            .start()?
            .restore(states)?;
        Ok(Self {
            processors,
            stopped_clocks,
            vcpus,
        })
    }
}

/// Starts the servers that a spec requires. They do not inherit the guest memory.
#[expect(unsafe_code, reason = "the servers must not use the guest memory")]
fn start_servers(
    spec: &VmSpec,
    passed: &PassedFiles,
    memory: &GuestMemory,
) -> Result<Servers, MachineError> {
    let start = || Servers::start(spec, passed);
    if !Servers::are_needed_by(spec) {
        return start();
    }
    // SAFETY: the new processes are the file servers, their starter and the ring server. Each of
    // them runs one function that uses only its own files and sockets, and exits without dropping
    // the values of this process.
    unsafe { memory.exclude_from_forks(start) }?
}

/// Tracks changes of the memory from now on. The snapshot must contain all current contents.
fn track_changes(
    snapshot: SnapshotId,
    spec: &VmSpec,
    io_devices: &IoDevices,
    board: &Board,
) -> Result<MemoryChanges, MachineError> {
    io_devices.begin_write_logs(spec)?;
    Ok(MemoryChanges::since(snapshot, &*board.vm, board.memory())?)
}

/// Checks that the parts of a saved state match its spec, and that the memory does. The images of
/// the pmem devices must be attached.
fn check_state(state: &MachineState, memory: &GuestMemory) -> Result<(), MachineError> {
    let processors = &state.spec.cpu;
    if !MemoryLayout::of_state(state)?.is_of(memory) {
        return Err(MachineError::WrongState {
            problem: "the memory size differs from the spec",
        });
    }
    if !state.spec.host_devices.is_empty() {
        return Err(MachineError::WrongState {
            problem: "a VM with PCI devices of the host cannot be restored",
        });
    }
    check_vcpu_count(&state.spec, state.vcpus.len())?;
    state.clocks.check(processors.possible())?;
    if !state.board.has_processor_state_of(processors) {
        return Err(MachineError::WrongState {
            problem: "the hotplug state of the vCPUs differs from the spec",
        });
    }
    if let Some(window) = state.board.large_bar_window() {
        window.check_saved(memory)?;
    }
    Ok(())
}

/// Checks that the number of possible vCPUs matches the spec.
fn check_vcpu_count(spec: &VmSpec, vcpu_count: usize) -> Result<(), MachineError> {
    if u32::try_from(vcpu_count) != Ok(spec.cpu.possible()) {
        return Err(MachineError::WrongState {
            problem: "the number of vCPUs differs from the spec",
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
