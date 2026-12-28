//! The creation of the virtio devices for a spec.
//!
//! Each kind of device has a method of [`DeviceAssembly`] that adds one device: it takes a part of
//! the spec and the open files, and keeps a handle for access from the host side.
//! `docs/writing-a-device.md` describes the steps for a new kind.

mod back_ends;
mod disks;
mod memory;
mod networks;
mod open_network;
mod pmem;
mod sockets;

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;

use kiln_block::RingSupply;
use kiln_entropy::Entropy;
use kiln_file_server::Connection;
use kiln_host_network::HostRules;
use kiln_spec::{ShareSpec, VmSpec};
use kiln_virtio::{Device, TransportError};
use serde_json::Value;

use super::MachineError;
use super::board::Board;
use super::host_files::DeviceFiles;
use super::io_devices::IoDevices;
use super::memory_devices::MemoryDevices;
use super::rate_limits::SharedLimiters;
use super::shares;
use super::workers::Workers;
use crate::events::EventSender;

pub(super) use disks::{error_of_disk, error_of_overlay, put_overlay};
pub(super) use networks::generate_mac_addresses;
pub use open_network::new_host_network;
pub(super) use open_network::open_network;

/// The virtio devices, with their host resources.
pub(super) struct VirtioDevices {
    /// The devices, in the order of their PCI slots.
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

/// A virtio device that is not yet in a PCI slot.
pub(super) struct NewDevice {
    /// The device.
    pub(super) device: Arc<dyn Device>,
    /// The part of the spec for error messages.
    pub(super) subject: DeviceSubject,
}

/// The part of the spec to which a device belongs, for the error if the device does not match a
/// saved state.
pub(super) enum DeviceSubject {
    /// A disk.
    Disk {
        /// The ID of the disk.
        id: String,
        /// The path of the disk.
        path: PathBuf,
    },
    /// A network card.
    Network {
        /// The ID of the network card.
        id: String,
    },
    /// A device that another process implements.
    VhostUser {
        /// The ID of the device.
        id: String,
    },
    /// A pmem device.
    Pmem {
        /// The ID of the device.
        id: String,
        /// The path of the image.
        path: PathBuf,
    },
    /// A device whose registers do not depend on files of the host.
    Other,
}

/// Creates the devices one after the other.
pub(super) struct DeviceAssembly<'a> {
    /// The board, without the new devices.
    board: &'a Board,
    /// Reports events of the devices.
    events: &'a EventSender,
    /// The metadata document for the network cards.
    metadata: Option<Arc<Value>>,
    /// Whether the VM tracks the changes of its memory.
    tracks_changes: bool,
    /// Whether a panic of the guest kernel causes a snapshot.
    saves_at_panic: bool,
    /// The devices so far.
    done: VirtioDevices,
}

/// Creates all virtio devices with their open files, in the order of their PCI slots. Values that
/// are missing in the spec are generated and added to it.
///
/// # Errors
///
/// Fails if the host cannot provide the required resources.
pub(super) fn of_spec(
    spec: &mut VmSpec,
    board: &Board,
    files: DeviceFiles,
    workers: Workers,
    events: &EventSender,
) -> Result<VirtioDevices, MachineError> {
    let limiters = SharedLimiters::of_spec(spec);
    let mut assembly = DeviceAssembly::new(spec, board, events, workers, limiters, files.rings);
    for (disk, file) in spec.disks.iter().zip(files.disks) {
        assembly.add_disk(disk, file)?;
    }
    let addressed = spec.position_of_addressed_network();
    let networks = spec.networks.iter_mut().zip(files.networks);
    for (position, (card, mut network)) in networks.enumerate() {
        if Some(position) != addressed {
            network.lease = None;
        }
        assembly.add_network(card, network)?;
    }
    if let (Some(vsock), Some(socket)) = (&spec.vsock, files.vsock) {
        assembly.add_vsock(vsock, socket)?;
    }
    let entropy = Entropy::new(assembly.done.workers.next()?);
    assembly.add(entropy, DeviceSubject::Other);
    if let Some(balloon) = &spec.balloon {
        assembly.add_balloon(balloon)?;
    }
    assembly.add_memory_growth(spec)?;
    for (share, server) in spec.shares.iter().zip(files.shares) {
        assembly.add_share(share, server)?;
    }
    assembly.done.io_devices.starter = files.starter;
    for device in &mut spec.vhost_user {
        assembly.add_vhost_user(device)?;
    }
    let images = files.pmem.into_iter().zip(board.memory().attached_files());
    for (device, (image, attached)) in spec.pmem.iter().zip(images) {
        assembly.add_pmem(device, image, attached.range())?;
    }
    Ok(assembly.finish())
}

impl<'a> DeviceAssembly<'a> {
    /// Returns an assembly without devices for a machine with this spec.
    pub(super) fn new(
        spec: &VmSpec,
        board: &'a Board,
        events: &'a EventSender,
        workers: Workers,
        limiters: SharedLimiters,
        rings: Arc<RingSupply>,
    ) -> Self {
        let metadata = spec.metadata.clone();
        Self {
            board,
            events,
            metadata: metadata.map(|metadata| Arc::new(Value::Object(metadata))),
            tracks_changes: spec.memory.track_changes,
            saves_at_panic: spec.lifecycle.panic_snapshot.is_some(),
            done: VirtioDevices {
                devices: Vec::new(),
                io_devices: IoDevices::new(limiters, rings),
                memory_devices: MemoryDevices::default(),
                workers,
                host_rules: BTreeMap::new(),
                addresses: BTreeMap::new(),
            },
        }
    }

    /// Adds the device of a shared directory with this file server.
    pub(super) fn add_share(
        &mut self,
        share: &ShareSpec,
        server: Connection,
    ) -> Result<(), MachineError> {
        let directory = shares::device(share, server, self.done.workers.of_share()?);
        let directory = self.add(directory, DeviceSubject::Other);
        self.done.io_devices.shares.push(directory);
        Ok(())
    }

    /// Returns the devices.
    pub(super) fn finish(self) -> VirtioDevices {
        self.done
    }

    /// Adds a device, and returns a handle for access from the host side.
    fn add<D: Device + 'static>(&mut self, device: D, subject: DeviceSubject) -> Arc<D> {
        let device = Arc::new(device);
        self.done.devices.push(NewDevice {
            device: device.clone(),
            subject,
        });
        device
    }
}

impl DeviceSubject {
    /// Converts the error for a device that cannot be restored to one that names the disk or the
    /// network card.
    pub(super) fn error_of_restore(self, error: MachineError) -> MachineError {
        if !matches!(
            error,
            MachineError::Transport(TransportError::OtherRegisters)
        ) {
            return error;
        }
        match self {
            Self::Disk { id, path } => MachineError::DiskChanged { id, path },
            // The only other register is the MAC address, which is from the spec.
            Self::Network { id } => MachineError::NetworkChanged { id },
            Self::VhostUser { id } => MachineError::BackEndChanged { id },
            Self::Pmem { id, path } => MachineError::PmemChanged { id, path },
            Self::Other => MachineError::WrongState {
                problem: "the configuration of a device differs from the spec",
            },
        }
    }
}
