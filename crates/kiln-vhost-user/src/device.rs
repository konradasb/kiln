//! The virtio device whose queues a back end serves.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use kiln_confinement::ThreadKind;
use kiln_event_loop::Worker;
use kiln_virtio::{Device, DeviceKind, Session, SessionRunner, features, read_registers};
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use crate::BackEndError;
use crate::back_end::{BackEnd, RequestRecord};
use crate::kinds::{
    NETWORK_REGISTERS, default_queue_count, network_registers, registers_size, set_queue_count,
    usable_features,
};
use crate::session::SessionTask;

/// The settings of a device.
#[derive(Clone, Debug)]
pub struct VhostUserSettings {
    /// The name of the device in log messages.
    pub name: String,
    /// The path of the Unix socket on which the back end listens.
    pub socket: PathBuf,
    /// The device type, which the back end must implement.
    pub kind: DeviceKind,
    /// The number of queues, at least [`default_queue_count`].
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
    /// The features that the guest is offered.
    offered: u64,
    /// The registers.
    registers: Mutex<Vec<u8>>,
    /// The back end between two sessions.
    pub(crate) resting: Mutex<Resting>,
    /// Whether the driver no longer waits for the requests of the current session.
    pub(crate) is_abandoned: AtomicBool,
    /// The event for queues without an interrupt vector, which nothing waits for.
    pub(crate) no_interrupt: Arc<EventFd>,
}

/// The back end between two sessions.
#[derive(Debug, Default)]
pub(crate) struct Resting {
    /// The back end, unless the connection has failed.
    pub(crate) back_end: Option<BackEnd>,
    /// The record of the requests in flight, for the same driver.
    pub(crate) record: Option<RequestRecord>,
}

impl VhostUser {
    /// Connects to a back end, which must already listen, and starts a worker for the device.
    ///
    /// # Errors
    ///
    /// Fails if the back end does not support the device, or if the host cannot create a thread.
    pub fn connect(settings: VhostUserSettings) -> Result<Self, BackEndError> {
        let mut back_end = BackEnd::connect(&settings.socket)?;
        check(&back_end, &settings)?;
        let registers = registers_of(&mut back_end, &settings)?;
        let of_front_end = match settings.kind {
            DeviceKind::Network => NETWORK_REGISTERS,
            _ => 0,
        };
        let resources = || {
            let worker = Worker::start_with_host_sockets(ThreadKind::DeviceClient, "vhost-user")?;
            Ok::<_, io::Error>((worker, Arc::new(EventFd::new(EFD_NONBLOCK)?)))
        };
        let (worker, no_interrupt) = resources().map_err(BackEndError::Host)?;
        Ok(Self {
            queue_sizes: vec![settings.queue_size; settings.queue_count.into()],
            shared: Arc::new(Shared {
                offered: usable_features(settings.kind, back_end.features) | of_front_end,
                settings,
                registers: Mutex::new(registers),
                resting: Mutex::new(Resting {
                    back_end: Some(back_end),
                    record: None,
                }),
                is_abandoned: AtomicBool::new(false),
                no_interrupt,
            }),
            runner: SessionRunner::new(Arc::new(worker)),
        })
    }
}

impl Shared {
    /// Connects to a new back end, which has to continue the work of the previous one. The driver
    /// has accepted `accepted`.
    pub(crate) fn connect_again(&self, accepted: u64) -> Result<BackEnd, BackEndError> {
        let back_end = BackEnd::connect(&self.settings.socket)?;
        check(&back_end, &self.settings)?;
        let missing = self.features_of_back_end(accepted) & !back_end.features;
        if missing != 0 {
            return Err(BackEndError::Features { missing });
        }
        Ok(back_end)
    }

    /// Returns the part of these features that the back end implements. The front end implements
    /// the others.
    pub(crate) fn features_of_back_end(&self, features: u64) -> u64 {
        match self.settings.kind {
            DeviceKind::Network => features & !NETWORK_REGISTERS,
            _ => features,
        }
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
            Ok(SessionTask::new(session, shared, sources.clone()))
        });
    }

    fn abandon_requests(&self) {
        self.shared.is_abandoned.store(true, Ordering::Release);
    }
}

/// Checks that a back end can serve the device.
fn check(back_end: &BackEnd, settings: &VhostUserSettings) -> Result<(), BackEndError> {
    if back_end.features & features::VERSION_1 == 0 {
        let what = "version 1 of the virtio specification";
        return Err(BackEndError::Unsupported { what });
    }
    // A back end for networks may count pairs of queues.
    let needed = match settings.kind {
        DeviceKind::Network => 1,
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
        return Ok(network_registers(settings.mac_address));
    }
    let size = registers_size(settings.kind);
    if size == 0 {
        return Ok(Vec::new());
    }
    let mut registers = back_end.registers(size)?;
    set_queue_count(settings.kind, &mut registers, settings.queue_count);
    Ok(registers)
}
