//! The assembly of a machine without its vCPUs, for a boot and for a restore.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use kiln_host_network::HostRules;
use kiln_spec::VmSpec;

use super::architecture::BoardState;
use super::board::Board;
use super::connected_console::ConnectedConsole;
use super::host_files::HostFiles;
use super::io_devices::IoDevices;
use super::memory_devices::MemoryDevices;
use super::virtio_devices::NewDevice;
use super::workers::Workers;
use super::{MachineError, rate_limits, virtio_devices};
use crate::events::EventSender;

/// A machine without vCPUs. Its virtio devices are not yet in the PCI slots.
pub(super) struct Assembly {
    /// The board.
    pub(super) board: Board,
    /// The console, if there is one.
    pub(super) console: Option<ConnectedConsole>,
    /// The virtio devices, in the order of their PCI slots.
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
}
