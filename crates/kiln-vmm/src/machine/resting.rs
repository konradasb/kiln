//! A machine at rest, which can be saved.
//!
//! A pause stops only the vCPUs, so it is short. The devices still process outstanding requests,
//! write to the guest memory and raise interrupts. All of this must end before the state and the
//! memory of a machine are consistent.
//!
//! The order is important for a save and for a restore. The last operations of a device can raise
//! interrupts, and pending interrupts are part of the vCPU state. The vCPUs are therefore saved
//! after all devices are at rest, and restored before the first device resumes.

mod restoring;

use std::mem;
use std::sync::Arc;

use kiln_memory::GuestMemory;
use kiln_snapshot::SnapshotId;
use kiln_spec::{SavedClock, VmSpec};

use super::architecture::{self, SavedClocks};
use super::board::{Board, RestingDevice};
use super::forking::require_helper;
use super::host_files::{DiskOrigin, HostFiles, Servers};
use super::loader::{BootFiles, Start};
use super::memory_changes::MemoryChanges;
use super::memory_layout::GrownMemory;
use super::passed_files::PassedFiles;
use super::pmem_files::{addresses_of_images, attach_images};
use super::provisions::{Groundwork, Provisions};
use super::restored_disks::RestoredDisks;
use super::restored_memory::RestoredMemory;
use super::state::MachineState;
use super::{IoDevices, MachineError, Parts, PausedMachine, host_support, shares};
use crate::PausedVcpus;
use crate::VcpuActivity;
pub(super) use restoring::Origin;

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
        host_support::check_spec(&state.spec)?;
        let Provisions {
            terminal,
            groundwork,
            files: passed,
            networks,
        } = provisions.into();
        let mut groundwork = groundwork.map_or_else(|| Groundwork::at_once(&state.spec), Ok)?;
        let most_vcpus = groundwork.hypervisor.max_vcpus();
        state.spec.cpu.check_hypervisor_limit(most_vcpus)?;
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
        let disks = DiskOrigin::Saved {
            disks,
            identities: mem::take(&mut state.disk_identities),
        };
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

    /// Returns the machine state, which matches the current contents of the memory. It lacks the
    /// states of the back ends of vhost-user devices, and the identities of the disks in a
    /// snapshot.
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
            disk_identities: Vec::new(),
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
