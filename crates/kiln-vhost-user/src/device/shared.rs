//! The state that a device shares with the task of its session.
//!
//! The task replaces a lost back end while the guest runs. This module therefore contains the
//! handshake with a successor, which must support everything that the driver already uses.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kiln_event::Event;
use kiln_virtio::network_queues::{CONTROL_QUEUE, MULTIQUEUE};
use kiln_virtio::{DeviceKind, features};

use super::VhostUserSettings;
use crate::BackEndError;
use crate::back_end::{BackEnd, ContactedBackEnd, RequestRecord};
use crate::back_end_socket::BackEndSocket;
use crate::connection::LostConnection;
use crate::kinds::{
    NETWORK_REGISTERS, default_queue_count, network_registers, registers_size, set_queue_count,
};
use crate::memory_updates::MemoryUpdates;
use crate::queue_pairs::QueuePairs;

/// The time limit for the handshake with the successor of a lost back end, after its first answer.
/// It is shorter than the time that a pause or a reset of the VM waits for its devices.
const LIMIT_OF_HANDSHAKE: Duration = Duration::from_secs(2);

/// The maximum number of lost back ends that keep their connections open. Kiln connects to no new
/// one until one of them closes its connection.
pub(crate) const MAX_LOST: usize = 8;

/// The state that the task of a session shares with the device.
#[derive(Debug)]
pub(crate) struct Shared {
    /// The settings.
    pub(crate) settings: VhostUserSettings,
    /// The socket on which the back ends listen.
    pub(super) socket: BackEndSocket,
    /// The features that the guest is offered.
    pub(super) offered: u64,
    /// The registers.
    pub(super) registers: Mutex<Vec<u8>>,
    /// The queue pairs, if the device is a network card.
    pub(crate) pairs: Option<QueuePairs>,
    /// The back end between two sessions.
    pub(crate) resting: Mutex<Resting>,
    /// The connections to earlier back ends that may still access the guest memory.
    pub(super) lost: Mutex<Vec<LostConnection>>,
    /// The changes in the use of the guest memory.
    pub(crate) memory_updates: MemoryUpdates,
    /// Whether the newest back end can log its writes to the guest memory.
    pub(super) can_log_writes: AtomicBool,
    /// Whether the newest back end can save and load its state.
    pub(super) can_transfer_state: AtomicBool,
    /// Whether the driver no longer waits for the requests of the current session.
    pub(crate) is_abandoned: AtomicBool,
    /// The event for queues without an interrupt vector, which nothing waits for.
    pub(crate) no_interrupt: Arc<Event>,
}

/// The back end between two sessions.
#[derive(Debug, Default)]
pub(crate) struct Resting {
    /// The back end, unless the connection has failed.
    pub(crate) back_end: Option<BackEnd>,
    /// A new back end that has not answered yet. Some back ends exit if a front end leaves them.
    pub(crate) contacted: Option<ContactedBackEnd>,
    /// The record of the requests in flight, for the same driver.
    pub(crate) record: Option<RequestRecord>,
}

impl Shared {
    /// Records the loss of a back end that may still access the guest memory.
    pub(crate) fn record_loss(&self, connection: LostConnection) {
        let mut lost = self.lost();
        let now = Instant::now();
        lost.retain(|connection| !connection.wait_until_closed(now));
        lost.push(connection);
    }

    /// Waits until no earlier back end can access the guest memory or its own storage for this
    /// device any more.
    ///
    /// # Errors
    ///
    /// Fails at the deadline.
    pub(crate) fn wait_for_lost_back_ends(&self, deadline: Instant) -> Result<(), BackEndError> {
        let mut lost = self.lost();
        lost.retain(|connection| !connection.wait_until_closed(deadline));
        if lost.is_empty() {
            Ok(())
        } else {
            Err(BackEndError::StillRunning)
        }
    }

    /// Locks the connections to earlier back ends.
    fn lost(&self) -> MutexGuard<'_, Vec<LostConnection>> {
        self.lost.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Connects to a new back end, without a wait for its answer.
    ///
    /// # Errors
    ///
    /// Fails if no back end listens, or if too many earlier ones keep their connections open. Each
    /// of them occupies a file of this process.
    pub(crate) fn contact(&self) -> Result<ContactedBackEnd, BackEndError> {
        let mut lost = self.lost();
        let now = Instant::now();
        lost.retain(|connection| !connection.wait_until_closed(now));
        if lost.len() >= MAX_LOST {
            return Err(BackEndError::StillRunning);
        }
        drop(lost);
        ContactedBackEnd::contact(self.socket.connect()?)
    }

    /// Completes the handshake with a new back end, which has to continue the work of the previous
    /// one. The driver has accepted `accepted`.
    pub(crate) fn negotiate_again(
        &self,
        mut contacted: ContactedBackEnd,
        accepted: u64,
    ) -> Result<BackEnd, BackEndError> {
        contacted.finish_by(Instant::now().checked_add(LIMIT_OF_HANDSHAKE));
        let mut back_end = BackEnd::negotiate_with(contacted)?;
        back_end.connection.finish_by(None);
        check(&back_end, &self.settings)?;
        // The check of the queues shows whether the back end supports as many pairs.
        let needed = self.features_of_back_end(accepted) & !MULTIQUEUE;
        let missing = needed & !back_end.features;
        if missing != 0 {
            return Err(BackEndError::Features { missing });
        }
        let can_log = back_end.can_log_writes();
        self.can_log_writes.store(can_log, Ordering::Release);
        let can_transfer = back_end.can_transfer_state();
        self.can_transfer_state
            .store(can_transfer, Ordering::Release);
        Ok(back_end)
    }

    /// Returns the part of these features that concerns the back end. The front end implements the
    /// others. DPDK serves only one queue pair without `VIRTIO_NET_F_MQ`.
    pub(crate) fn features_of_back_end(&self, features: u64) -> u64 {
        match self.settings.kind {
            DeviceKind::Network => features & !(NETWORK_REGISTERS | CONTROL_QUEUE),
            _ => features,
        }
    }

    /// Returns whether the driver uses the queue with this index.
    pub(crate) fn is_selected(&self, queue: usize) -> bool {
        let pairs = self.pairs.as_ref();
        pairs.is_none_or(|pairs| pairs.is_selected(queue))
    }

    /// Reads the registers from the back end again. Returns whether they have changed.
    pub(crate) fn refresh_registers(&self, back_end: &mut BackEnd) -> Result<bool, BackEndError> {
        let new = registers_of(back_end, &self.settings)?;
        let mut registers = self
            .registers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let is_changed = *registers != new;
        *registers = new;
        Ok(is_changed)
    }
}

/// Checks that a back end can serve the device.
pub(super) fn check(back_end: &BackEnd, settings: &VhostUserSettings) -> Result<(), BackEndError> {
    if back_end.features & features::VERSION_1 == 0 {
        let what = "version 1 of the virtio specification";
        return Err(BackEndError::Unsupported { what });
    }
    // A back end for networks may count queue pairs, as DPDK does. One without support for several
    // pairs can only count queues.
    let is_multiqueue = back_end.features & MULTIQUEUE != 0;
    let needed = match settings.kind {
        DeviceKind::Network if is_multiqueue || settings.queue_count == 2 => {
            settings.queue_count / 2
        }
        _ => settings.queue_count,
    };
    let default = default_queue_count(settings.kind);
    // Without a number, the back end supports the minimum.
    let supported = back_end.max_queue_count.unwrap_or(default.into());
    if supported < needed.into() {
        return Err(BackEndError::TooFewQueues { supported });
    }
    Ok(())
}

/// Returns the registers of the device.
pub(super) fn registers_of(
    back_end: &mut BackEnd,
    settings: &VhostUserSettings,
) -> Result<Vec<u8>, BackEndError> {
    if settings.kind == DeviceKind::Network {
        let pair_count = settings.queue_count / 2;
        return Ok(network_registers(settings.mac_address, pair_count));
    }
    let size = registers_size(settings.kind);
    if size == 0 {
        return Ok(Vec::new());
    }
    let mut registers = back_end.registers(size)?;
    set_queue_count(settings.kind, &mut registers, settings.queue_count);
    Ok(registers)
}
