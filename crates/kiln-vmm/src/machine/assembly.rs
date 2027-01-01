//! The assembly of a machine without its vCPUs, for a boot and for a restore.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::mem;
use std::net::Ipv4Addr;
use std::sync::Arc;

use kiln_host_network::HostRules;
use kiln_hypervisor::Hypervisor;
use kiln_spec::VmSpec;

use super::address_limit::AddressLimit;
use super::architecture::{BoardState, GuestProcessors};
use super::board::Board;
use super::connected_console::ConnectedConsole;
use super::host_files::HostFiles;
use super::host_sleep::HostSleep;
use super::hotplug::EjectedDisks;
use super::io_devices::IoDevices;
use super::loader::{LateFiles, Loader};
use super::memory_devices::MemoryDevices;
use super::parts::Parts;
use super::restored_memory::NOT_RESTORED;
use super::virtio_devices::NewDevice;
use super::workers::Workers;
use super::working_set::EarlyUse;
use super::{MachineError, rate_limits, virtio_devices};
use crate::events::{EventSender, MachineEvents};
use crate::snapshot::SnapshotTarget;

/// A machine without vCPUs.
pub(super) struct Assembly {
    /// The board.
    pub(super) board: Board,
    /// The console, if there is one.
    pub(super) console: Option<ConnectedConsole>,
    /// The virtio devices that are not in the PCI slots yet, in the order of the slots.
    pub(super) devices: Vec<NewDevice>,
    /// The devices for the guest's I/O.
    pub(super) io_devices: IoDevices,
    /// The devices for the guest's memory.
    pub(super) memory_devices: MemoryDevices,
    /// The workers for further devices.
    pub(super) workers: Workers,
    /// The firewall rules on the host for automatic networks, by the ID of the network card.
    pub(super) host_rules: BTreeMap<String, HostRules>,
    /// The addresses at which the host reaches the guest, by the ID of the network card.
    pub(super) addresses: BTreeMap<String, Ipv4Addr>,
}

impl Assembly {
    /// Creates the devices for a spec, with the open files. Values that are missing in the spec are
    /// generated and added to it. For a boot, `state` is the default.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot provide the required resources.
    pub(super) fn new(
        spec: &mut VmSpec,
        mut board: Board,
        files: HostFiles,
        events: &EventSender,
        state: &BoardState,
    ) -> Result<Self, MachineError> {
        let groundwork = files.groundwork;
        let console = ConnectedConsole::new(
            &mut board,
            files.console,
            groundwork.console_worker,
            events,
            state.serial.clone(),
            rate_limits::of_console(&spec.serial),
        )?;
        let workers = Workers::new(spec.io.workers, groundwork.device_worker);
        let virtio = virtio_devices::of_spec(spec, &board, files.devices, workers, events)?;
        Ok(Self {
            board,
            console,
            devices: virtio.devices,
            io_devices: virtio.io_devices,
            memory_devices: virtio.memory_devices,
            workers: virtio.workers,
            host_rules: virtio.host_rules,
            addresses: virtio.addresses,
        })
    }

    /// Does the same as [`Self::new`] for a boot, and adds the devices to the PCI slots, with those
    /// of the host after the virtio devices.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot provide the required resources, or if there are too few slots.
    pub(super) fn with_devices_in_slots(
        spec: &mut VmSpec,
        board: Board,
        mut files: HostFiles,
        events: &EventSender,
        state: &BoardState,
    ) -> Result<Self, MachineError> {
        let host_devices = mem::take(&mut files.devices.host_devices);
        let mut assembly = Self::new(spec, board, files, events, state)?;
        for device in mem::take(&mut assembly.devices) {
            assembly.board.add_virtio(device.device)?;
        }
        for device in host_devices {
            assembly.board.add_host_device(device)?;
        }
        Ok(assembly)
    }

    /// Returns the parts of a machine whose guest has never run. A restore then adds the parts of
    /// the saved guest. The virtio devices must already be in the PCI slots.
    pub(super) fn into_parts(
        self,
        spec: VmSpec,
        processors: GuestProcessors,
        hypervisor: Arc<dyn Hypervisor>,
        loader: Loader,
        panic_target: Option<Arc<SnapshotTarget>>,
        (sender, events): (EventSender, MachineEvents),
    ) -> Parts {
        Parts {
            spec,
            address_limit: AddressLimit::of_processors(&processors, &*hypervisor),
            processors,
            stopped_clocks: None,
            paused_at: None,
            host_sleep: HostSleep::new(),
            events,
            sender,
            board: self.board,
            io_devices: self.io_devices,
            memory_devices: self.memory_devices,
            ejected_disks: EjectedDisks::default(),
            lost_writes: Vec::new(),
            workers: self.workers,
            hypervisor,
            loader,
            host_rules: self.host_rules,
            addresses: self.addresses,
            console: self.console,
            late_files: LateFiles::default(),
            panic_target,
            changes: None,
            earlier_disk_changes: Vec::new(),
            pager: None,
            read_ahead: None,
            early_use: EarlyUse::Unknown(NOT_RESTORED),
            held_vcpus: Vec::new(),
            is_log_unused: Cell::new(false),
        }
    }
}
