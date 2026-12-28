//! Hotplug of disks, network cards, shared directories, pmem devices and PCI devices of the host.

use std::collections::BTreeSet;
use std::mem;
use std::os::fd::OwnedFd;

use kiln_error_codes::ErrorCode;
use kiln_spec::{DiskSpec, HostDeviceSpec, NetworkSpec, ShareSpec, SpecError, VmSpec};
use kiln_trace::try_in_span;
use kiln_vfio_files::HostDeviceFiles;
use thiserror::Error;

use super::{Phase, StopReason, Vm, VmState};
use crate::machine::{Parts, UnpluggedDevice};
use crate::{ChildNetwork, DiskFiles, MachineError};

mod pmem_devices;

/// The reason why a device cannot be added or removed.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum HotplugError {
    /// The VM was not created for hotplug.
    #[error("the VM does not support hotplug")]
    NotHotpluggable,
    /// The guest is not running.
    #[error("the VM is {state}, and devices can be changed only in a running or paused VM")]
    NoGuest {
        /// The state of the VM.
        state: VmState,
    },
    /// A snapshot is in progress, and a new device would contradict it.
    #[error("a snapshot of the VM is in progress")]
    SnapshotInProgress,
    /// A debugger is attached to the VM, and controls when the guest runs.
    #[error("a debugger is attached to the VM")]
    DebuggerAttached,
    /// The device does not exist.
    #[error("the VM has no {kind} `{id}`; it has {known}")]
    NoDevice {
        /// The kind of the device.
        kind: &'static str,
        /// The requested ID.
        id: String,
        /// The existing IDs.
        known: String,
    },
    /// The VM already has a device with this ID.
    #[error("the VM already has a device with the ID `{id}`")]
    Exists {
        /// The ID.
        id: String,
    },
    /// The disk has layers, whose files cannot be passed.
    #[error("a disk with `layers` cannot be added to a running VM")]
    Layers,
    /// The image of the disk consists of several files, and the client passes only one.
    #[error(
        "a disk with `referenced_files` cannot be added to a running VM; convert its image with `kiln \
         disk convert`"
    )]
    ReferencedFiles,
    /// The network has a wrong number of files for vhost-net.
    #[error(
        "the network card requires {expected} open files of vhost-net, but its network has {given}"
    )]
    Vhost {
        /// The number of queue pairs, or 0 if the card does not have `vhost`.
        expected: usize,
        /// The number of files.
        given: usize,
    },
    /// The network has another number of queue pairs than the spec of the card.
    #[error("the network card has {expected} queue pairs, but its network has {given}")]
    Queues {
        /// The number of queue pairs in the spec.
        expected: u32,
        /// The number of queue pairs of the network.
        given: usize,
    },
    /// The spec of the device is invalid, or contradicts the spec of the VM.
    #[error(transparent)]
    Invalid(#[from] SpecError),
    /// The host cannot provide the device.
    #[error(transparent)]
    Machine(#[from] MachineError),
    /// The machine has failed, and the VM has stopped.
    #[error("the VM has stopped")]
    Ended,
}

/// The kinds of devices that can be added and removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceKind {
    /// A disk.
    Disk,
    /// A network card.
    Network,
    /// A shared directory, whose ID is its tag.
    Share,
    /// A pmem device.
    Pmem,
    /// A PCI device of the host.
    Host,
}

/// The two directions of hotplug.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlugChange {
    /// The guest has the device now.
    Added,
    /// The guest has released the device.
    Removed,
}

/// A device that was added to a running VM, or removed from it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceChange {
    /// The kind of the device.
    pub kind: DeviceKind,
    /// The ID of the device.
    pub id: String,
    /// The direction.
    pub change: PlugChange,
}

impl HotplugError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotHotpluggable => ErrorCode::NotHotpluggable,
            Self::NoGuest { .. } | Self::Ended => ErrorCode::StateNotAllowed,
            Self::SnapshotInProgress => ErrorCode::SnapshotInProgress,
            Self::DebuggerAttached => ErrorCode::DebuggerAttached,
            Self::NoDevice { .. } => ErrorCode::DeviceNotFound,
            Self::Exists { .. } => ErrorCode::DeviceExists,
            Self::Layers | Self::ReferencedFiles | Self::Queues { .. } | Self::Vhost { .. } => {
                ErrorCode::InvalidValue
            }
            Self::Invalid(error) => error.code(),
            Self::Machine(error) => error.code(),
        }
    }

    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::NotHotpluggable => {
                Some("create the VM with `lifecycle.hotplug = true` in its spec".to_owned())
            }
            Self::Machine(error) => error.fix(),
            _ => None,
        }
    }
}

impl Vm {
    /// Adds a disk to the running guest, which detects it without a rescan. The spec of the VM
    /// contains the disk from then on. `files` are the open files of the disk.
    ///
    /// The guest is paused while the disk is connected.
    ///
    /// # Errors
    ///
    /// Fails without any change if the VM does not support hotplug, is neither running nor paused,
    /// or has no free PCI slot, and if the spec of the disk is invalid.
    pub fn add_disk(&mut self, disk: DiskSpec, files: DiskFiles) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        if !disk.layers.is_empty() {
            return Err(HotplugError::Layers);
        }
        if !disk.referenced_files.is_empty() {
            return Err(HotplugError::ReferencedFiles);
        }
        let mut spec = self.spec.clone();
        check_id(&spec, disk.id.as_deref())?;
        spec.disks.push(disk);
        spec.name_devices();
        spec.validate()?;
        let disk = spec.disks.pop().ok_or(HotplugError::Ended)?;
        let parts = self.parts_mut().ok_or(HotplugError::Ended)?;
        let device = create(|| parts.create_disk(spec, disk, files))?;
        self.plug(device)
    }

    /// Adds a network card to the running guest, which detects it without a rescan. The spec of the
    /// VM contains the card from then on.
    ///
    /// The guest is paused while the card is connected. Unlike at a boot, the kernel of the guest
    /// does not configure the addresses of the card.
    ///
    /// # Errors
    ///
    /// Fails without any change if the VM does not support hotplug, is neither running nor paused,
    /// or has no free PCI slot, and if the spec of the card is invalid.
    pub fn add_network(
        &mut self,
        card: NetworkSpec,
        network: ChildNetwork,
    ) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let queue_count = network.queue_count();
        if usize::try_from(card.queues) != Ok(queue_count) {
            return Err(HotplugError::Queues {
                expected: card.queues,
                given: queue_count,
            });
        }
        let expected = if card.vhost { queue_count } else { 0 };
        let given = network.vhost_file_count();
        if expected != given {
            return Err(HotplugError::Vhost { expected, given });
        }
        let mut spec = self.spec.clone();
        check_id(&spec, card.id.as_deref())?;
        spec.networks.push(card);
        spec.name_devices();
        spec.validate()?;
        let card = spec.networks.pop().ok_or(HotplugError::Ended)?;
        let parts = self.parts_mut().ok_or(HotplugError::Ended)?;
        let device = create(|| parts.create_network(spec, card, network))?;
        self.plug(device)
    }

    /// Requests the guest to release a disk. The spec no longer contains the disk after the guest
    /// has released it, which can take arbitrarily long. A repeated request notifies the guest
    /// again. A reboot of the guest completes the removal too.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not support hotplug, is neither running nor paused, or has no such
    /// disk.
    pub fn request_disk_removal(&mut self, id: &str) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let disks = self.spec.disks.iter();
        let ids = disks.map(|disk| disk.id.as_deref().unwrap_or_default());
        let index = find("disk", id, ids)?;
        let parts = self.parts().ok_or(HotplugError::Ended)?;
        request_removal(|| parts.request_disk_removal(index))
    }

    /// Requests the guest to release a network card, like [`Self::request_disk_removal`].
    ///
    /// # Errors
    ///
    /// Fails if the VM does not support hotplug, is neither running nor paused, or has no such
    /// network card.
    pub fn request_network_removal(&mut self, id: &str) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let cards = self.spec.networks.iter();
        let ids = cards.map(|card| card.id.as_deref().unwrap_or_default());
        let index = find("network card", id, ids)?;
        let parts = self.parts().ok_or(HotplugError::Ended)?;
        request_removal(|| parts.request_network_removal(index))
    }

    /// Adds a shared directory to the running guest, which detects it without a rescan, and has to
    /// mount it by its tag. The spec of the VM contains the share from then on.
    ///
    /// `directory` must be open for reading. If the guest may write to the directory, it must also
    /// be open with `O_APPEND`, and otherwise without: the process that serves the directory takes
    /// the access of the guest from this flag.
    ///
    /// This method waits up to 5 s for the file server. The guest runs in the meantime, and is
    /// paused while the device is connected.
    ///
    /// # Errors
    ///
    /// Fails without any change if the VM does not support hotplug, is neither running nor paused,
    /// or has no free PCI slot, if another device has the tag as its ID, if the spec of the share
    /// is invalid, and if the directory cannot be served.
    pub fn add_share(&mut self, share: ShareSpec, directory: &OwnedFd) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let mut spec = self.spec.clone();
        check_tag(&spec, share.tag.as_deref())?;
        spec.shares.push(share);
        spec.name_devices();
        spec.validate()?;
        let share = spec.shares.pop().ok_or(HotplugError::Ended)?;
        let parts = self.parts_mut().ok_or(HotplugError::Ended)?;
        let device = create(|| parts.create_share(spec, share, directory))?;
        self.plug(device)
    }

    /// Requests the guest to release a shared directory, like [`Self::request_disk_removal`]. The
    /// file server exits after the guest has released the directory.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not support hotplug, is neither running nor paused, or has no share
    /// with this tag.
    pub fn request_share_removal(&mut self, tag: &str) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let shares = self.spec.shares.iter();
        let tags = shares.map(|share| share.tag.as_deref().unwrap_or_default());
        let index = find("shared directory", tag, tags)?;
        let parts = self.parts().ok_or(HotplugError::Ended)?;
        request_removal(|| parts.request_share_removal(index))
    }

    /// Adds a PCI device of the host to the running guest, which detects it without a rescan. The
    /// spec of the VM contains the device from then on. `files` are the open files of the device.
    ///
    /// If the VM has no such device yet, this method waits until all of the guest memory is
    /// allocated and pinned. The guest runs in the meantime, and is paused while the device is
    /// connected.
    ///
    /// # Errors
    ///
    /// Fails without any change if the VM does not support hotplug, is neither running nor paused,
    /// or has no free PCI slot, if the spec of the VM excludes such devices, and if the device
    /// cannot be passed through.
    pub fn add_host_device(
        &mut self,
        device: HostDeviceSpec,
        files: HostDeviceFiles,
    ) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let mut spec = self.spec.clone();
        check_id(&spec, device.id.as_deref())?;
        spec.host_devices.push(device);
        spec.name_devices();
        spec.validate()?;
        let device = spec.host_devices.pop().ok_or(HotplugError::Ended)?;
        let parts = self.parts_mut().ok_or(HotplugError::Ended)?;
        let device = create(|| parts.take_host_device(spec, device, files))?;
        self.plug_with(|parts| parts.plug_host_device(device))
    }

    /// Requests the guest to release a PCI device of the host, like
    /// [`Self::request_disk_removal`]. The host has the device again after the guest has released
    /// it.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not support hotplug, is neither running nor paused, or has no such
    /// device.
    pub fn request_host_device_removal(&mut self, id: &str) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let devices = self.spec.host_devices.iter();
        let ids = devices.map(|device| device.id.as_deref().unwrap_or_default());
        let index = find("host device", id, ids)?;
        let parts = self.parts().ok_or(HotplugError::Ended)?;
        request_removal(|| parts.request_host_device_removal(index))
    }

    /// Removes the devices that the guest has ejected, with or without a request. During a
    /// snapshot or a debugger session, the devices stay until its end.
    pub(super) fn remove_ejected(&mut self) {
        if !self.spec.lifecycle.hotplug || self.is_being_saved() || self.has_debugger() {
            return;
        }
        let ejected = self.parts().map_or_default(Parts::take_ejected);
        if ejected.is_empty() {
            return;
        }
        let mut removed = Vec::new();
        self.with_paused_vcpus(|parts| removed = parts.unplug(ejected));
        if let Some(parts) = self.parts() {
            parts.finish_removal(removed);
        }
    }

    /// Copies the values from the machine that hotplug can change.
    pub(super) fn adopt_devices(&mut self) {
        if !self.spec.lifecycle.hotplug {
            return;
        }
        let parts = self.parts();
        if let Some((spec, addresses)) =
            parts.map(|parts| (parts.spec().clone(), parts.addresses().clone()))
        {
            let changes = changes_between(&self.spec, &spec);
            self.device_changes.extend(changes);
            self.spec = spec;
            self.addresses = addresses;
        }
    }

    /// Returns the devices that were added and removed since the last call.
    pub fn take_device_changes(&mut self) -> Vec<DeviceChange> {
        mem::take(&mut self.device_changes)
    }

    /// Checks that devices can be added and removed now.
    fn check_hotplug(&self) -> Result<(), HotplugError> {
        if !self.spec.lifecycle.hotplug {
            return Err(HotplugError::NotHotpluggable);
        }
        if self.is_being_saved() {
            return Err(HotplugError::SnapshotInProgress);
        }
        if self.has_debugger() {
            return Err(HotplugError::DebuggerAttached);
        }
        match self.state() {
            VmState::Running | VmState::Paused => Ok(()),
            state => Err(HotplugError::NoGuest { state }),
        }
    }

    /// Connects a device to the guest.
    fn plug(&mut self, device: UnpluggedDevice) -> Result<(), HotplugError> {
        self.plug_with(|parts| parts.plug(device))
    }

    /// Connects a device to the guest with `plug`, while the vCPUs are paused.
    fn plug_with(
        &mut self,
        plug: impl FnOnce(&mut Parts) -> Result<(), MachineError>,
    ) -> Result<(), HotplugError> {
        try_in_span("device.plug", || {
            let mut result = Err(HotplugError::Ended);
            self.with_paused_vcpus(|parts| {
                result = try_in_span("device.connect", || plug(parts)).map_err(HotplugError::from);
            });
            result
        })
    }

    /// Calls a function while the vCPUs are paused, and adopts the devices of the machine. The VM
    /// stops if a vCPU cannot be paused or resumed, or if a part of the memory is lost.
    pub(super) fn with_paused_vcpus(&mut self, call: impl FnOnce(&mut Parts)) {
        let pause_limit = self.pause_limit();
        let result = match self.take_phase() {
            Phase::Running(machine) => machine.pause_within(pause_limit).and_then(|mut machine| {
                call(machine.parts_mut());
                self.resume_machine(machine)
            }),
            Phase::Paused(mut machine) => {
                call(machine.parts_mut());
                machine.place_doorbells();
                Ok(Phase::Paused(machine))
            }
            phase => Ok(phase),
        };
        match result {
            Ok(phase) => self.phase = phase,
            Err(error) => self.end(StopReason::Failed, Some(error)),
        }
        self.adopt_devices();
    }
}

/// Creates a device on the host with `create`, while the guest continues to run.
fn create<T>(create: impl FnOnce() -> Result<T, MachineError>) -> Result<T, HotplugError> {
    Ok(try_in_span("device.create", create)?)
}

/// Notifies the guest with `request` that it is to release a device. The guest answers later, when
/// no span is in progress.
fn request_removal(request: impl FnOnce() -> Result<(), MachineError>) -> Result<(), HotplugError> {
    Ok(try_in_span("device.request_removal", request)?)
}

/// Returns the differences between the devices of two specs.
fn changes_between(before: &VmSpec, after: &VmSpec) -> Vec<DeviceChange> {
    let disks = |spec: &VmSpec| {
        spec.disks
            .iter()
            .filter_map(|disk| disk.id.clone())
            .collect()
    };
    let networks = |spec: &VmSpec| {
        spec.networks
            .iter()
            .filter_map(|card| card.id.clone())
            .collect()
    };
    let shares = |spec: &VmSpec| {
        spec.shares
            .iter()
            .filter_map(|share| share.tag.clone())
            .collect()
    };
    let pmem = |spec: &VmSpec| {
        spec.pmem
            .iter()
            .filter_map(|device| device.id.clone())
            .collect()
    };
    let hosts = |spec: &VmSpec| {
        spec.host_devices
            .iter()
            .filter_map(|device| device.id.clone())
            .collect()
    };
    let mut changes = Vec::new();
    let mut compare = |before: BTreeSet<String>, after: BTreeSet<String>, kind: DeviceKind| {
        let difference = |one: &BTreeSet<String>, other: &BTreeSet<String>, change| {
            let ids = one.difference(other).cloned();
            ids.map(|id| DeviceChange { kind, id, change })
                .collect::<Vec<_>>()
        };
        changes.extend(difference(&before, &after, PlugChange::Removed));
        changes.extend(difference(&after, &before, PlugChange::Added));
    };
    compare(disks(before), disks(after), DeviceKind::Disk);
    compare(networks(before), networks(after), DeviceKind::Network);
    compare(shares(before), shares(after), DeviceKind::Share);
    compare(pmem(before), pmem(after), DeviceKind::Pmem);
    compare(hosts(before), hosts(after), DeviceKind::Host);
    changes
}

/// Checks that no removable device has the explicit ID of a new device. The tag of a shared
/// directory may be the same.
fn check_id(spec: &VmSpec, id: Option<&str>) -> Result<(), HotplugError> {
    let disks = spec.disks.iter().map(|disk| disk.id.as_deref());
    let networks = spec.networks.iter().map(|card| card.id.as_deref());
    let pmem = spec.pmem.iter().map(|device| device.id.as_deref());
    let hosts = spec.host_devices.iter().map(|device| device.id.as_deref());
    let mut ids = disks.chain(networks).chain(pmem).chain(hosts);
    match id {
        Some(id) if ids.any(|known| known == Some(id)) => {
            Err(HotplugError::Exists { id: id.to_owned() })
        }
        _ => Ok(()),
    }
}

/// Checks that no removable device has the explicit tag of a new shared directory. The ID of
/// another device counts too, because `kiln device rm` accepts both.
fn check_tag(spec: &VmSpec, tag: Option<&str>) -> Result<(), HotplugError> {
    check_id(spec, tag)?;
    let mut shares = spec.shares.iter();
    match tag {
        Some(tag) if shares.any(|share| share.tag.as_deref() == Some(tag)) => {
            Err(HotplugError::Exists { id: tag.to_owned() })
        }
        _ => Ok(()),
    }
}

/// Returns the position of an ID.
fn find<'id>(
    kind: &'static str,
    id: &str,
    known: impl Iterator<Item = &'id str> + Clone,
) -> Result<usize, HotplugError> {
    let position = known.clone().position(|known| known == id);
    position.ok_or_else(|| HotplugError::NoDevice {
        kind,
        id: id.to_owned(),
        known: super::list_of_ids(known),
    })
}
