//! The virtio device whose queues a back end serves.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kiln_confinement::ThreadKind;
use kiln_event::Event;
use kiln_event_loop::Worker;
use kiln_units::ByteSize;
use kiln_virtio::network_queues::{CONTROL_QUEUE, MULTIQUEUE};
use kiln_virtio::{Device, DeviceKind, Session, SessionRunner, features, read_registers};

use crate::BackEndError;
use crate::back_end::{BackEnd, ContactedBackEnd, NO_WRITE_LOG, RequestRecord};
use crate::back_end_socket::{BackEndSocket, PassedBackEnd};
use crate::connection::{Connection, LostConnection};
use crate::device_state::NO_STATE_TRANSFER;
use crate::kinds::{
    NETWORK_REGISTERS, default_queue_count, network_registers, registers_size, set_queue_count,
    usable_features,
};
use crate::memory_updates::MemoryUpdates;
use crate::queue_pairs::QueuePairs;
use crate::session::SessionTask;

/// The time limit for the handshake with a back end that is added to a running VM. The thread that
/// adds the device also serves other clients.
const LIMIT_WHILE_RUNNING: Duration = Duration::from_secs(5);

/// The time limit for the handshake with the successor of a lost back end, after its first answer.
/// It is shorter than the time that a pause or a reset of the VM waits for its devices.
const LIMIT_OF_HANDSHAKE: Duration = Duration::from_secs(2);

/// The maximum number of lost back ends that keep their connections open. Kiln connects to no new
/// one until one of them closes its connection.
pub(crate) const MAX_LOST: usize = 8;

/// The name of the thread of a device.
const THREAD_NAME: &str = "vhost-user";

/// The settings of a device.
#[derive(Clone, Debug)]
pub struct VhostUserSettings {
    /// The name of the device in log messages.
    pub name: String,
    /// The path of the Unix socket on which the back end listens.
    pub socket: PathBuf,
    /// The device type, which the back end must implement.
    pub kind: DeviceKind,
    /// The number of queues that the back end serves, at least [`default_queue_count`]. A network
    /// card has two for each pair. If it has several pairs, it also has a control queue, which this
    /// number does not include.
    pub queue_count: u16,
    /// The maximum size of each queue, a power of two.
    pub queue_size: u16,
    /// The MAC address of a network card. Other device types ignore it.
    pub mac_address: [u8; 6],
}

/// A virtio device whose queues a back end serves.
#[derive(Debug)]
pub struct VhostUser {
    /// The maximum size of each queue.
    queue_sizes: Vec<u16>,
    /// The state that the task of a session shares with the device.
    shared: Arc<Shared>,
    /// The runner of the task that supervises the back end.
    runner: SessionRunner,
}

/// The state that the task of a session shares with the device.
#[derive(Debug)]
pub(crate) struct Shared {
    /// The settings.
    pub(crate) settings: VhostUserSettings,
    /// The socket on which the back ends listen.
    socket: BackEndSocket,
    /// The features that the guest is offered.
    offered: u64,
    /// The registers.
    registers: Mutex<Vec<u8>>,
    /// The queue pairs, if the device is a network card.
    pub(crate) pairs: Option<QueuePairs>,
    /// The back end between two sessions.
    pub(crate) resting: Mutex<Resting>,
    /// The connections to earlier back ends that may still access the guest memory.
    lost: Mutex<Vec<LostConnection>>,
    /// The changes in the use of the guest memory.
    pub(crate) memory_updates: MemoryUpdates,
    /// Whether the newest back end can log its writes to the guest memory.
    can_log_writes: AtomicBool,
    /// Whether the newest back end can save and load its state.
    can_transfer_state: AtomicBool,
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

/// A change in the use of the guest memory that the back end has to receive.
#[derive(Debug)]
#[must_use = "the back end may not know the change yet"]
pub struct MemoryUpdate {
    /// The state of the device.
    shared: Arc<Shared>,
}

impl MemoryUpdate {
    /// Waits until the back end has applied the change. A lost back end needs no wait, because the
    /// next one receives the change first.
    ///
    /// # Errors
    ///
    /// Fails at the deadline. The back end may still receive the change later.
    pub fn wait_until(self, deadline: Instant) -> Result<(), BackEndError> {
        self.shared.memory_updates.wait_until(deadline)
    }
}

impl VhostUser {
    /// Connects to a back end, which must already listen, and starts a worker for the device.
    ///
    /// # Errors
    ///
    /// Fails if the back end does not support the device, or if the host cannot create a thread.
    pub fn connect(settings: VhostUserSettings) -> Result<Self, BackEndError> {
        let socket = BackEndSocket::at(settings.socket.clone());
        let connection = socket.connect()?;
        Self::with_connection(settings, socket, connection, || {
            Worker::start_with_host_sockets(ThreadKind::DeviceClient, THREAD_NAME).map(Arc::new)
        })
    }

    /// Uses a back end to which a client has connected, for a VM that is already confined. The
    /// back end has 5 s for the handshake.
    ///
    /// # Errors
    ///
    /// Fails if the files are unsuitable, if the back end does not support the device or does not
    /// reply in time, or if the host cannot create a thread.
    pub fn with_passed_back_end(
        settings: VhostUserSettings,
        back_end: PassedBackEnd,
    ) -> Result<Self, BackEndError> {
        let (socket, mut connection) = BackEndSocket::passed(settings.socket.clone(), back_end)?;
        connection.finish_by(Instant::now().checked_add(LIMIT_WHILE_RUNNING));
        Self::with_connection(settings, socket, connection, || {
            Worker::start_as(ThreadKind::DeviceClient, THREAD_NAME).map(Arc::new)
        })
    }

    /// Performs the handshake over a new connection, and starts a worker for the device. A time
    /// limit of the connection applies only to the handshake.
    pub(crate) fn with_connection(
        settings: VhostUserSettings,
        socket: BackEndSocket,
        connection: Connection,
        start_worker: impl FnOnce() -> io::Result<Arc<Worker>>,
    ) -> Result<Self, BackEndError> {
        let mut back_end = BackEnd::negotiate(connection)?;
        check(&back_end, &settings)?;
        let registers = registers_of(&mut back_end, &settings)?;
        back_end.connection.finish_by(None);
        let pairs = match settings.kind {
            DeviceKind::Network => Some(QueuePairs::new(settings.queue_count)),
            _ => None,
        };
        let of_pairs = pairs.as_ref().map_or(0, QueuePairs::features);
        let of_front_end = match settings.kind {
            DeviceKind::Network => NETWORK_REGISTERS | of_pairs,
            _ => 0,
        };
        let queue_count = usize::from(settings.queue_count);
        let has_control_queue = of_pairs & CONTROL_QUEUE != 0;
        let queue_count = queue_count.saturating_add(has_control_queue.into());
        let worker = start_worker().map_err(BackEndError::Host)?;
        let no_interrupt = Arc::new(Event::new().map_err(BackEndError::Host)?);
        Ok(Self {
            queue_sizes: vec![settings.queue_size; queue_count],
            shared: Arc::new(Shared {
                offered: usable_features(settings.kind, back_end.features) | of_front_end,
                settings,
                socket,
                registers: Mutex::new(registers),
                pairs,
                can_log_writes: AtomicBool::new(back_end.can_log_writes()),
                can_transfer_state: AtomicBool::new(back_end.can_transfer_state()),
                resting: Mutex::new(Resting {
                    back_end: Some(back_end),
                    contacted: None,
                    record: None,
                }),
                lost: Mutex::default(),
                memory_updates: MemoryUpdates::default(),
                is_abandoned: AtomicBool::new(false),
                no_interrupt,
            }),
            runner: SessionRunner::new(worker),
        })
    }

    /// Returns the state that the task of a session shares with the device.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn shared(&self) -> &Shared {
        &self.shared
    }

    /// Returns the settings.
    #[must_use]
    pub fn settings(&self) -> &VhostUserSettings {
        &self.shared.settings
    }

    /// Informs the back end that files were attached to the guest memory, or detached from it.
    pub fn update_memory(&self) -> MemoryUpdate {
        self.shared.memory_updates.announce();
        self.pass_update()
    }

    /// Waits until no earlier back end can access the guest memory any more. A back end that has
    /// failed, but not exited, could otherwise write to the memory of the next guest. The device
    /// must be at rest.
    ///
    /// # Errors
    ///
    /// Fails at the deadline.
    pub fn wait_for_lost_back_ends(&self, deadline: Instant) -> Result<(), BackEndError> {
        let mut lost = self.shared.lost();
        lost.retain(|connection| !connection.wait_until_closed(deadline));
        if lost.is_empty() {
            Ok(())
        } else {
            Err(BackEndError::StillRunning)
        }
    }

    /// Returns whether the back end can log its writes to the guest memory.
    #[must_use]
    pub fn can_log_writes(&self) -> bool {
        self.shared.can_log_writes.load(Ordering::Acquire)
    }

    /// Checks that the back end can log its writes to the guest memory.
    ///
    /// # Errors
    ///
    /// Fails if [`Self::can_log_writes`] returns `false`.
    pub fn check_write_log(&self) -> Result<(), BackEndError> {
        self.can_log_writes().then_some(()).ok_or(NO_WRITE_LOG)
    }

    /// Has the back end log its writes to the guest memory in [`GuestMemory::write_log`], or end
    /// this. The log contains all writes after the end of the wait for the update. If the back end
    /// is lost, all pages count as written.
    ///
    /// While the log is active, a new back end that cannot log its writes does not serve the
    /// device, which waits for another one.
    ///
    /// [`GuestMemory::write_log`]: kiln_memory::GuestMemory::write_log
    pub fn log_writes(&self, is_logged: bool) -> MemoryUpdate {
        self.shared.memory_updates.log_writes(is_logged);
        self.pass_update()
    }

    /// Checks that the back end can save and load its state.
    ///
    /// # Errors
    ///
    /// Fails if the back end cannot do this.
    pub fn check_state_transfer(&self) -> Result<(), BackEndError> {
        let can_transfer = self.shared.can_transfer_state.load(Ordering::Acquire);
        can_transfer.then_some(()).ok_or(NO_STATE_TRANSFER)
    }

    /// Returns the state of the back end while the device is at rest. Only another back end for the
    /// same device can interpret the state.
    ///
    /// # Errors
    ///
    /// Fails if the back end cannot save its state or was lost, if the state is larger than
    /// `max_size`, or at the deadline. The device can continue, but with a new connection if the
    /// back end has not replied.
    pub fn save_state(
        &self,
        max_size: ByteSize,
        deadline: Instant,
    ) -> Result<Vec<u8>, BackEndError> {
        self.exchange_at_rest(deadline, |back_end| back_end.save_state(max_size, deadline))
    }

    /// Passes a state from [`Self::save_state`] to the back end of a device that has not started.
    ///
    /// # Errors
    ///
    /// Fails if the back end cannot use the state, or at the deadline.
    pub fn load_state(&self, state: &[u8], deadline: Instant) -> Result<(), BackEndError> {
        self.exchange_at_rest(deadline, |back_end| back_end.load_state(state, deadline))
    }

    /// Exchanges messages with the back end between two sessions, until the deadline.
    fn exchange_at_rest<T>(
        &self,
        deadline: Instant,
        exchange: impl FnOnce(&mut BackEnd) -> Result<T, BackEndError>,
    ) -> Result<T, BackEndError> {
        let resting = self.shared.resting.lock();
        let mut resting = resting.unwrap_or_else(PoisonError::into_inner);
        let back_end = resting.back_end.as_mut().ok_or(BackEndError::Closed)?;
        back_end.connection.finish_by(Some(deadline));
        let result = exchange(back_end);
        back_end.connection.finish_by(None);
        let is_usable = match &result {
            Ok(_) => true,
            Err(error) => matches!(
                error,
                BackEndError::Host(_)
                    | BackEndError::Rejected { .. }
                    | BackEndError::StateTransfer { .. }
                    | BackEndError::Unsupported { .. }
            ),
        };
        if !is_usable {
            // A late reply would be mistaken for that to another request.
            resting.back_end = None;
        }
        result
    }

    /// Wakes the task, which passes the change to the back end.
    fn pass_update(&self) -> MemoryUpdate {
        self.runner.wake();
        MemoryUpdate {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Shared {
    /// Records the loss of a back end that may still access the guest memory.
    pub(crate) fn record_loss(&self, connection: LostConnection) {
        let mut lost = self.lost();
        let now = Instant::now();
        lost.retain(|connection| !connection.wait_until_closed(now));
        lost.push(connection);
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

impl Device for VhostUser {
    fn kind(&self) -> DeviceKind {
        self.shared.settings.kind
    }

    fn features(&self) -> u64 {
        self.shared.offered
    }

    fn queue_features(&self) -> u64 {
        // The back end serves the queues, so its features are part of `features`.
        features::VERSION_1
    }

    fn queue_sizes(&self) -> &[u16] {
        &self.queue_sizes
    }

    fn read_configuration(&self, offset: u64, data: &mut [u8]) {
        let registers = self.shared.registers.lock();
        read_registers(
            &registers.unwrap_or_else(PoisonError::into_inner),
            offset,
            data,
        );
    }

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) {
        self.shared.is_abandoned.store(false, Ordering::Release);
        if let Err(error) = session.use_interrupt_events() {
            // The back end cannot serve the queues without events, so the device does not work.
            let name = &self.shared.settings.name;
            log::error!("cannot create the events of the device `{name}`: {error}");
        }
        let shared = Arc::clone(&self.shared);
        self.runner.start(session, |session, sources| {
            SessionTask::new(session, shared, sources.clone())
        });
    }

    fn commanded_settings(&self) -> Vec<u8> {
        let selected = self.shared.pairs.as_ref().map(QueuePairs::selected);
        // One pair is the default.
        let several = selected.filter(|&count| count > 1);
        several.map_or_else(Vec::new, |count| count.to_le_bytes().into())
    }

    fn restore_commanded_settings(&self, saved: &[u8]) -> bool {
        match (&self.shared.pairs, saved) {
            (Some(pairs), []) => pairs.select(1),
            (Some(pairs), [low, high]) => pairs.select(u16::from_le_bytes([*low, *high])),
            (Some(_), _) => false,
            (None, saved) => saved.is_empty(),
        }
    }

    fn abandon_requests(&self) {
        self.shared.is_abandoned.store(true, Ordering::Release);
    }

    fn forget_driver(&self) {
        if let Some(pairs) = &self.shared.pairs {
            pairs.select(1);
        }
    }
}

/// Checks that a back end can serve the device.
fn check(back_end: &BackEnd, settings: &VhostUserSettings) -> Result<(), BackEndError> {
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
fn registers_of(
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
