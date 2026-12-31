//! Hotplug of disks, network cards, shared directories, vhost-user devices, pmem devices and PCI
//! devices of the host.

use std::mem;
use std::os::fd::OwnedFd;

use kiln_spec::{DiskSpec, HostDeviceSpec, NetworkSpec, ShareSpec, VmSpec};
use kiln_trace::try_in_span;
use kiln_vfio_files::HostDeviceFiles;

use super::{Phase, StopReason, Vm, VmState};
use crate::machine::{Parts, RemovableDevice, UnpluggedDevice, check_features};
use crate::{ChildNetwork, DeviceKind, DiskFiles, MachineError};

mod device_changes;
mod ejected_devices;
mod error;
mod pmem_devices;
mod vhost_user_devices;

use device_changes::changes_between;
pub use device_changes::{DeviceChange, PlugChange};
pub use error::HotplugError;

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
        let (spec, disk) = self.check_new(DeviceKind::Disk, disk, |spec| &mut spec.disks)?;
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
        let (spec, card) = self.check_new(DeviceKind::Network, card, |spec| &mut spec.networks)?;
        let parts = self.parts_mut().ok_or(HotplugError::Ended)?;
        let device = create(|| parts.create_network(spec, card, network))?;
        self.plug(device)
    }

    /// Requests the guest to release a device. `id` is the tag of a shared directory, or the ID of
    /// another device. The spec no longer contains the device after the guest has released it,
    /// which can take arbitrarily long. A repeated request notifies the guest again. A reboot of
    /// the guest completes the removal too.
    ///
    /// Afterwards, the file server of a shared directory exits, the connection to the back end of a
    /// vhost-user device is closed, and the host has its PCI device again. The image of a pmem
    /// device is unlocked after other devices have used all their buffers in the image. A forked
    /// child keeps an inherited image locked until its end.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not support hotplug, is neither running nor paused, or has no such
    /// device.
    pub fn request_removal(&mut self, kind: DeviceKind, id: &str) -> Result<(), HotplugError> {
        self.check_hotplug()?;
        let known = kind.ids(&self.spec);
        let index = known.iter().position(|known| *known == Some(id));
        let index = index.ok_or_else(|| HotplugError::NoDevice {
            kind: kind.name(),
            id: id.to_owned(),
            known: super::list_of_ids(known.into_iter().flatten()),
        })?;
        let parts = self.parts().ok_or(HotplugError::Ended)?;
        // The guest answers later, when no span is in progress.
        let request = || parts.request_removal(RemovableDevice { kind, index });
        Ok(try_in_span("device.request_removal", request)?)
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
        let (spec, share) = self.check_new(DeviceKind::Share, share, |spec| &mut spec.shares)?;
        let parts = self.parts_mut().ok_or(HotplugError::Ended)?;
        let device = create(|| parts.create_share(spec, share, directory))?;
        self.plug(device)
    }

    /// Adds a PCI device of the host to the running guest, which detects it without a rescan. The
    /// spec of the VM contains the device from then on. `files` are the open files of the device.
    ///
    /// If the VM has no such device yet, this method waits until all of the guest memory is
    /// allocated and pinned. The guest runs in the meantime, unless some of its memory is
    /// missing, and is paused while the device is connected.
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
        let (spec, device) =
            self.check_new(DeviceKind::Host, device, |spec| &mut spec.host_devices)?;
        self.extend_memory(
            |parts| parts.take_host_device(spec, device, files),
            Parts::plug_host_device,
        )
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
            // A tag can be the same as the ID of a disk.
            let has_id = |change: &&DeviceChange| change.kind != DeviceKind::Share;
            let added = changes.iter().filter(has_id);
            for device in added.filter(|change| change.change == PlugChange::Added) {
                self.lost_writes.remove(&device.id);
            }
            self.device_changes.extend(changes);
            self.spec = spec;
            self.addresses = addresses;
        }
        let errors = self.parts_mut().map_or_default(Parts::take_lost_writes);
        self.note_lost_writes(errors);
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

    /// Checks a new device of this kind before anything is created for it, and assigns its ID.
    /// Returns the spec of the VM, which does not contain the device yet, and the device.
    /// `devices` returns the list for the device in a spec.
    fn check_new<T>(
        &self,
        kind: DeviceKind,
        device: T,
        devices: fn(&mut VmSpec) -> &mut Vec<T>,
    ) -> Result<(VmSpec, T), HotplugError> {
        let mut spec = self.spec.clone();
        devices(&mut spec).push(device);
        if let Some(id) = kind.ids(&spec).last().copied().flatten() {
            check_unused(&self.spec, kind, id)?;
        }
        spec.name_devices();
        spec.validate()?;
        check_features(&spec)?;
        let device = devices(&mut spec).pop().ok_or(HotplugError::Ended)?;
        Ok((spec, device))
    }

    /// Connects a device to the guest.
    fn plug(&mut self, device: UnpluggedDevice) -> Result<(), HotplugError> {
        self.plug_with(|parts| parts.plug(device))
    }

    /// Creates a device that changes or completes the guest memory with `create_device`, and
    /// connects it to the guest with `plug`. If memory is missing, one pause contains both steps.
    /// Otherwise, the guest runs during the first one.
    fn extend_memory<T>(
        &mut self,
        create_device: impl FnOnce(&mut Parts) -> Result<T, MachineError>,
        plug: impl FnOnce(&mut Parts, T) -> Result<(), MachineError>,
    ) -> Result<(), HotplugError> {
        let parts = self.parts_mut().ok_or(HotplugError::Ended)?;
        if parts.is_restoring() {
            return self.plug_with(|parts| {
                let device = try_in_span("device.create", || create_device(parts))?;
                plug(parts, device)
            });
        }
        let device = create(|| create_device(parts))?;
        self.plug_with(|parts| plug(parts, device))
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
            // The VM may have stopped at the resumption.
            if result.is_ok() && matches!(self.phase, Phase::Stopped(..)) {
                return Err(HotplugError::Ended);
            }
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

/// Checks that no other device has the explicit ID of a new device of this kind.
///
/// The ID can be the same as the tag of a shared directory. A new tag, however, differs from all
/// IDs, because `kiln device rm` accepts both.
fn check_unused(spec: &VmSpec, kind: DeviceKind, id: &str) -> Result<(), HotplugError> {
    let kinds: &[DeviceKind] = match kind {
        DeviceKind::Share => &DeviceKind::ALL,
        _ => &DeviceKind::WITH_DISTINCT_IDS,
    };
    if kinds.iter().any(|kind| kind.ids(spec).contains(&Some(id))) {
        return Err(HotplugError::Exists { id: id.to_owned() });
    }
    Ok(())
}
