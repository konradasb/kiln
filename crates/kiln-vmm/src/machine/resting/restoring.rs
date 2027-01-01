//! The creation of a resting machine from the state and the open files of a guest that has already
//! run, for a restore and for a fork.
//!
//! The state is untrusted, so a check of its consistency precedes the creation of the VM. The
//! threads of the pager, the loader and the vCPUs then work in parallel with the creation of the
//! devices.

use std::mem;
use std::sync::Arc;

use kiln_memory::GuestMemory;
use kiln_snapshot::SnapshotId;
use kiln_spec::{SavedClock, VmSpec};

use super::{RestingMachine, track_changes};
use crate::events::EventSender;
use crate::machine::MachineError;
use crate::machine::architecture::{
    BoardState, GuestProcessors, SavedClocks, SavedVcpu, StoppedClocks,
};
use crate::machine::assembly::Assembly;
use crate::machine::board::{Board, RestingDevice};
use crate::machine::empty_vm::EmptyVm;
use crate::machine::host_files::HostFiles;
use crate::machine::loader::{BootFiles, Loader, Start};
use crate::machine::memory_changes::MemoryChanges;
use crate::machine::memory_layout::MemoryLayout;
use crate::machine::pager::Pager;
use crate::machine::restored_memory::RestoredMemory;
use crate::machine::state::MachineState;
use crate::machine::vcpu_threads::new_vcpu_threads;
use crate::machine::working_set::{EarlyUse, ReadAhead};
use crate::open_files::prepare_open_files;
use crate::vcpus::RestoringVcpus;

/// The inputs for a machine that has already run.
pub(in crate::machine) struct Origin {
    /// The machine state.
    pub(in crate::machine) state: MachineState,
    /// The guest memory.
    pub(in crate::machine) memory: RestoredMemory,
    /// The time of the clocks after the restore.
    pub(in crate::machine) clock: SavedClock,
    /// The open files for the spec in the state.
    pub(in crate::machine) files: HostFiles,
    /// The boot files for a reboot, if they exist on this host.
    pub(in crate::machine) boot_files: Option<Arc<BootFiles>>,
    /// The resources of the start, to release when the guest has probably started.
    pub(in crate::machine) start: Option<Start>,
}

impl RestingMachine {
    /// Creates a machine from its open files. This method opens no files.
    pub(in crate::machine) fn from_origin(origin: Origin) -> Result<Self, MachineError> {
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
            disk_identities: _,
            time_to_deadline_ms: _,
        } = state;
        let snapshot = memory.snapshot;
        prepare_open_files();
        let (sender, events) = files.groundwork.take_events()?;
        let accessible = AccessibleMemory::new(memory, &sender)?;
        let is_forked = start.is_none();
        let mut loader =
            Loader::start_idle(boot_files, accessible.memory.clone(), sender.clone(), start)?;
        let hypervisor = Arc::clone(&files.groundwork.hypervisor);
        let panic_target = files.panic_target.take().map(Arc::new);
        let empty = files.groundwork.take_vm()?;
        let mut board = create_board(empty, accessible.memory, &sender, &board_state)?;
        // The vCPU threads set the states in parallel with the creation of the devices.
        let restoring =
            RestoringProcessors::start(&spec, &mut board, vcpus, clocks, clock, &sender)?;
        let mut assembly = Assembly::new(&mut spec, board, files, &sender, &board_state)?;
        assembly.io_devices.restore_resolved(resolved);
        let io_devices = &assembly.io_devices;
        io_devices.load_back_ends(&spec, &back_end_states)?;
        let (devices, changes) = restore_devices(&mut assembly, &spec, &board_state, snapshot)?;
        let vcpus = restoring.vcpus.wait()?;
        assembly.board.restore_interrupts(&board_state)?;
        loader.wait_until_confined()?;
        // The control thread of a forked VM is confined already.
        if accessible.read_ahead.is_some() && !is_forked {
            loader.wake_up_here();
        }
        let mut parts = assembly.into_parts(
            spec,
            restoring.processors,
            hypervisor,
            loader,
            panic_target,
            (sender, events),
        );
        parts.stopped_clocks = Some(restoring.stopped_clocks);
        parts.changes = changes;
        parts.pager = accessible.pager;
        parts.read_ahead = accessible.read_ahead;
        parts.early_use = accessible.early_use;
        Ok(Self {
            vcpus,
            devices,
            parts,
        })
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

/// Creates the board of a restored machine in an empty VM. The memory must already be accessible.
fn create_board(
    mut empty: EmptyVm,
    memory: GuestMemory,
    events: &EventSender,
    state: &BoardState,
) -> Result<Board, MachineError> {
    empty.add_memory(&memory)?;
    empty.vm.add_attached_files(&memory.attached_files())?;
    let mut board = Board::new(empty, memory, events, state)?;
    board.complete_vm()?;
    Ok(board)
}

/// Adds the virtio devices of an assembly to their PCI slots, with their saved states, and connects
/// the interrupts. Returns the devices, and the tracking of changes since `snapshot`, if the spec
/// enables it.
fn restore_devices(
    assembly: &mut Assembly,
    spec: &VmSpec,
    state: &BoardState,
    snapshot: Option<SnapshotId>,
) -> Result<(Vec<RestingDevice>, Option<MemoryChanges>), MachineError> {
    // The devices write to the memory before they resume, and these writes must be tracked too.
    let snapshot = snapshot.filter(|_| spec.memory.track_changes);
    let changes = snapshot.map(|id| track_changes(id, spec, &assembly.io_devices, &assembly.board));
    let changes = changes.transpose()?;
    let devices = mem::take(&mut assembly.devices);
    let devices = assembly.board.restore_virtio(devices, &state.virtio)?;
    assembly.board.connect_interrupts()?;
    Ok((devices, changes))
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
