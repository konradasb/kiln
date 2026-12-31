//! The devices for the guest's I/O.

mod back_end_states;

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_block::{Block, RingSupply};
use kiln_file_server::ServerStarter;
use kiln_net::Network;
use kiln_packet_filter::{PacketFilter, ResolvedAddress};
use kiln_pmem::Pmem;
use kiln_shared_directory::SharedDirectory;
use kiln_spec::VmSpec;
use kiln_vhost_user::{BackEndError, MemoryUpdate, VhostUser};
use kiln_vsock::Vsock;

use super::MachineError;
use super::rate_limits::SharedLimiters;

/// The time limit for all back ends of vhost-user devices to use a new memory table, or to start
/// their write logs. The thread that waits for them also serves the clients of the VM.
const TIME_FOR_MEMORY: Duration = Duration::from_secs(5);

/// The I/O devices, for access from the host side.
#[derive(Debug)]
pub(crate) struct IoDevices {
    /// The disks, in the order of the spec.
    pub(crate) disks: Vec<Arc<Block>>,
    /// The network cards, in the order of the spec.
    pub(crate) networks: Vec<Arc<Network>>,
    /// The shared directories, in the order of the spec.
    pub(crate) shares: Vec<Arc<SharedDirectory>>,
    /// The starter of the file servers of further shared directories, if the machine supports
    /// hotplug.
    pub(super) starter: Option<ServerStarter>,
    /// The vsock device.
    pub(crate) vsock: Option<Arc<Vsock>>,
    /// The devices that other processes implement, in the order of the spec.
    pub(super) back_ends: Vec<Arc<VhostUser>>,
    /// The pmem devices, in the order of the spec.
    pub(crate) pmem: Vec<Arc<Pmem>>,
    /// The rate limiters of the groups.
    pub(crate) limiters: SharedLimiters,
    /// The source of the `io_uring` instances of the disks.
    pub(crate) rings: Arc<RingSupply>,
}

impl IoDevices {
    /// Returns a value without devices.
    pub(super) fn new(limiters: SharedLimiters, rings: Arc<RingSupply>) -> Self {
        Self {
            disks: Vec::new(),
            networks: Vec::new(),
            shares: Vec::new(),
            starter: None,
            vsock: None,
            back_ends: Vec::new(),
            pmem: Vec::new(),
            limiters,
            rings,
        }
    }

    /// Returns the addresses that each network card may reach because of the names that the guest
    /// has looked up. The list is empty if there are none.
    pub(super) fn resolved(&self) -> Vec<Vec<ResolvedAddress>> {
        let filters = self.networks.iter().map(|network| network.filter());
        let resolved = filters.map(|filter| filter.map_or_default(PacketFilter::resolved));
        let resolved: Vec<_> = resolved.collect();
        if resolved.iter().all(Vec::is_empty) {
            return Vec::new();
        }
        resolved
    }

    /// Restores the addresses of [`Self::resolved`].
    pub(super) fn restore_resolved(&self, resolved: Vec<Vec<ResolvedAddress>>) {
        for (network, addresses) in self.networks.iter().zip(resolved) {
            if let Some(filter) = network.filter() {
                filter.restore(addresses, Instant::now());
            }
        }
    }

    /// Has Kiln serve all network cards itself, so that every write to guest memory is recorded.
    ///
    /// # Errors
    ///
    /// Fails if the host kernel continues to serve a card. It then serves the others again too.
    fn suspend_vhost(&self, spec: &VmSpec) -> Result<(), MachineError> {
        let cards = self.networks.iter().enumerate();
        let results = cards.map(|(index, card)| {
            let suspended = card.suspend_vhost();
            suspended.map_err(|source| vhost_not_stopped(spec, index, source))
        });
        let result = results.fold(Ok(()), Result::and);
        result.inspect_err(|_| self.resume_vhost())
    }

    /// Ensures that the host kernel does not access the guest memory while the devices are at rest.
    ///
    /// # Errors
    ///
    /// Fails if the kernel does not return the queues of a card.
    pub(super) fn release_vhost(&self, spec: &VmSpec) -> Result<(), MachineError> {
        let mut cards = self.networks.iter().enumerate();
        cards.try_for_each(|(index, card)| {
            let released = card.release_vhost();
            released.map_err(|source| vhost_not_stopped(spec, index, source))
        })
    }

    /// Ensures that no process of the host writes to the memory of the next guest. The devices must
    /// be at rest. Waits up to 5 s for back ends of vhost-user devices that have failed.
    ///
    /// # Errors
    ///
    /// Fails if the kernel does not return the queues of a card, or if such a back end does not
    /// close its connection.
    pub(super) fn release_memory(&self, spec: &VmSpec) -> Result<(), MachineError> {
        self.release_vhost(spec)?;
        let now = Instant::now();
        let deadline = now.checked_add(TIME_FOR_MEMORY).unwrap_or(now);
        self.back_ends.iter().try_for_each(|device| {
            let result = device.wait_for_lost_back_ends(deadline);
            result.map_err(|source| error_of_back_end(device, source))
        })
    }

    /// Lets the host kernel serve the network cards with vhost-net again.
    fn resume_vhost(&self) {
        self.networks.iter().for_each(|card| card.resume_vhost());
    }

    /// Tells vhost-net and the back ends of vhost-user devices which images of pmem devices are a
    /// part of the guest memory now, and waits up to 5 s for the back ends.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses the change for a card, or if a back end does not reply in time.
    /// Both may then still access the previous images, which stay mapped.
    pub(super) fn update_vhost_memory(&self) -> Result<(), MachineError> {
        let results = self.networks.iter().map(|card| card.update_vhost_memory());
        let result = results.fold(Ok(()), Result::and);
        let result = result.map_err(MachineError::exhausted(
            "to change the guest memory of vhost-net",
        ));
        result.and(self.update_memory_of_back_ends())
    }

    /// Passes the guest memory to the back ends of vhost-user devices, all at the same time.
    fn update_memory_of_back_ends(&self) -> Result<(), MachineError> {
        self.update_back_ends(VhostUser::update_memory)
    }

    /// Returns whether all back ends of vhost-user devices can log their writes to the guest
    /// memory.
    pub(crate) fn back_ends_can_log(&self) -> bool {
        self.back_end_without_log().is_none()
    }

    /// Returns the ID of the first vhost-user device whose back end cannot log its writes to the
    /// guest memory.
    pub(crate) fn back_end_without_log(&self) -> Option<&str> {
        let mut back_ends = self.back_ends.iter();
        let device = back_ends.find(|device| !device.can_log_writes())?;
        Some(&device.settings().name)
    }

    /// Ensures that every write of a device to the guest memory is logged. Kiln then serves all
    /// network cards itself. The back ends of vhost-user devices log their writes, and have up to
    /// 5 s to start this. The logs contain all writes after the end of this method.
    ///
    /// # Errors
    ///
    /// Fails if the host kernel continues to serve a card, or if a back end cannot log its writes
    /// or does not reply in time. Nothing is logged then.
    pub(super) fn begin_write_logs(&self, spec: &VmSpec) -> Result<(), MachineError> {
        self.suspend_vhost(spec)?;
        let mut back_ends = self.back_ends.iter();
        let checked = back_ends.try_for_each(|device| {
            let checked = device.check_write_log();
            checked.map_err(|source| error_of_back_end(device, source))
        });
        let begun = checked.and_then(|()| self.update_back_ends(|device| device.log_writes(true)));
        begun.inspect_err(|_| self.end_write_logs())
    }

    /// Ends the logs of [`Self::begin_write_logs`], without a wait.
    pub(super) fn end_write_logs(&self) {
        self.resume_vhost();
        for device in &self.back_ends {
            // Further entries have no effect.
            let _ = device.log_writes(false);
        }
    }

    /// Requests a change from all back ends of vhost-user devices at the same time, and waits up to
    /// 5 s for them.
    fn update_back_ends(
        &self,
        change: impl Fn(&VhostUser) -> MemoryUpdate,
    ) -> Result<(), MachineError> {
        if self.back_ends.is_empty() {
            return Ok(());
        }
        let updates = self.back_ends.iter().map(|device| change(device));
        let updates: Vec<_> = updates.collect();
        let now = Instant::now();
        let deadline = now.checked_add(TIME_FOR_MEMORY).unwrap_or(now);
        let results = updates.into_iter().zip(&self.back_ends);
        let results = results.map(|(update, device)| {
            let result = update.wait_until(deadline);
            result.map_err(|source| error_of_back_end(device, source))
        });
        results.fold(Ok(()), Result::and)
    }

    /// Announces the MAC addresses of the guest on the networks of the host.
    pub(crate) fn announce_networks(&self) {
        self.networks.iter().for_each(|card| card.announce());
    }

    /// Discards what the devices know about the previous guest: its exit code, and the names that
    /// it has looked up. The devices must be at rest.
    pub(super) fn forget_guest(&self) {
        if let Some(vsock) = &self.vsock {
            vsock.forget_exit_code();
        }
        for filter in self.networks.iter().filter_map(|network| network.filter()) {
            filter.forget_lookups();
        }
    }

    /// Records the start of a pause of the VM for the addresses that the guest may reach.
    pub(super) fn begin_pause(&self, now: Instant) {
        for filter in self.networks.iter().filter_map(|network| network.filter()) {
            filter.begin_pause(now);
        }
    }

    /// Discounts a pause of the VM for the addresses that the guest may reach.
    pub(super) fn end_pause(&self) {
        for filter in self.networks.iter().filter_map(|network| network.filter()) {
            filter.end_pause(Instant::now());
        }
    }
}

/// Returns the error for the network card with this index, which the host kernel still serves.
fn vhost_not_stopped(spec: &VmSpec, index: usize, source: io::Error) -> MachineError {
    let card = spec.networks.get(index).and_then(|card| card.id.clone());
    MachineError::VhostNotStopped {
        card: card.unwrap_or_default(),
        source,
    }
}

/// Returns the error of the machine for an error of a back end.
fn error_of_back_end(device: &VhostUser, source: BackEndError) -> MachineError {
    let settings = device.settings();
    MachineError::BackEnd {
        id: settings.name.clone(),
        socket: settings.socket.clone(),
        source,
    }
}
