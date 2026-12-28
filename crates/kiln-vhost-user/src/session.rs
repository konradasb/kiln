//! The task that starts and stops the back end for a driver, and replaces a lost connection.
//!
//! ```text
//!              start                    connection fails
//!   Resting ----------> Serving ------------------------------> Lost
//!      ^                   |                                     |
//!      |    stop: the back end completes all requests            | connect, continue
//!      +-------------------+                                     v
//!      ^                                                      Serving
//!      +---- stop: nothing was in flight, or the driver is gone -- Lost
//! ```
//!
//! After a loss, only the used ring in guest memory shows how far the back end has come. That is
//! enough if the back end returns chains in order, or if it had returned all of them. Otherwise a
//! new back end needs the record of the requests in flight, which outlives the old one. Without the
//! record, some requests would be lost or executed twice, so the device reports an error instead.

use std::os::unix::net::UnixStream;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use kiln_event_loop::{Progress, Source, Sources, Task, Token, Wakeup};
use kiln_virtio::{ActiveQueue, DriverSignal, QueueError, Session, SessionOrigin};
use vmm_sys_util::eventfd::EventFd;

use crate::BackEndError;
use crate::back_end::{BackEnd, RequestRecord, ServedQueue};
use crate::device::Shared;
use crate::kinds::is_in_order;

/// The time between two attempts to connect.
const RETRY_INTERVAL: Duration = Duration::from_millis(100);

/// The token of the socket for requests of the front end, which only reports the end of the
/// connection.
const CONNECTION: Token = Token(0);

/// The token of the socket for requests of the back end.
const REQUESTS: Token = Token(1);

/// The task that supervises the back end during a session.
#[derive(Debug)]
pub(crate) struct SessionTask {
    /// The state of the device.
    shared: Arc<Shared>,
    /// The registration of the sockets.
    sources: Sources,
    /// The enabled queues.
    queues: Vec<ActiveQueue>,
    /// The features that the driver has accepted.
    features: u64,
    /// The signal to the driver.
    signal: Arc<DriverSignal>,
    /// The origin of the session, until the back end is taken over from the previous one.
    origin: Option<SessionOrigin>,
    /// The state of the queues.
    phase: Phase,
    /// Whether the device has to stop.
    is_stopping: bool,
    /// The back end, if it is connected.
    back_end: Option<BackEnd>,
    /// The record of the requests in flight.
    record: Option<RequestRecord>,
    /// The sockets of the back end, which stay registered as long as they exist.
    sockets: Vec<Source<Arc<UnixStream>>>,
    /// Whether the current loss of the back end was logged.
    is_loss_logged: bool,
}

/// The state of the queues.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    /// No request is in flight, and the position of each queue is known.
    Resting,
    /// The back end serves the queues.
    Serving,
    /// The back end was lost while it served the queues.
    Lost,
    /// Nothing serves the queues until the driver resets the device.
    Broken,
}

/// The reason why a new back end cannot continue the queues.
#[derive(Debug, thiserror::Error)]
enum Discontinuity {
    /// The requests in flight are unknown.
    #[error(
        "requests were in flight, and the back end keeps no record of them \
         (`VHOST_USER_PROTOCOL_F_INFLIGHT_SHMFD`)"
    )]
    NoRecord,
    /// The driver has violated the protocol.
    #[error(transparent)]
    Queue(#[from] QueueError),
}

impl SessionTask {
    /// Returns a task for this session.
    pub(crate) fn new(session: Session, shared: Arc<Shared>, sources: Sources) -> Self {
        Self {
            shared,
            sources,
            queues: session.queues,
            features: session.features,
            signal: session.signal,
            origin: Some(session.origin),
            phase: Phase::Resting,
            is_stopping: false,
            back_end: None,
            record: None,
            sockets: Vec::new(),
            is_loss_logged: false,
        }
    }

    /// Takes over the back end from the previous session.
    fn take_over(&mut self) {
        let Some(origin) = self.origin.take() else {
            return;
        };
        let mut resting = self
            .shared
            .resting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.back_end = resting.back_end.take();
        self.record = resting.record.take();
        if origin == SessionOrigin::NewDriver {
            // The record describes requests of the previous driver.
            self.record = None;
        }
    }

    /// Passes the queues to the back end, and connects to a new one if necessary. After a failure,
    /// the next attempt takes place later.
    fn start(&mut self) -> Progress {
        match self.try_to_start() {
            Ok(()) => {
                if self.is_loss_logged && self.phase == Phase::Serving {
                    let name = &self.shared.settings.name;
                    log::info!("connected to the vhost-user back end of `{name}` again");
                    self.is_loss_logged = false;
                }
                Progress::Waiting
            }
            Err(error) => {
                self.lose(&error);
                if self.phase == Phase::Broken {
                    return Progress::Waiting;
                }
                let time = Instant::now().checked_add(RETRY_INTERVAL);
                time.map_or(Progress::Waiting, Progress::Paused)
            }
        }
    }

    /// Passes the queues to the back end, and connects to a new one if necessary.
    fn try_to_start(&mut self) -> Result<(), BackEndError> {
        if self.back_end.is_none() {
            self.connect()?;
        }
        let Some(back_end) = &mut self.back_end else {
            return Ok(());
        };
        let is_continued = self.phase == Phase::Lost;
        if is_continued {
            let has_record = self.record.is_some() && back_end.has_records();
            let is_in_order = is_in_order(self.shared.settings.kind);
            if let Err(error) = continue_after_loss(&mut self.queues, has_record || is_in_order) {
                let name = &self.shared.settings.name;
                log::error!("the device `{name}` cannot continue: {error}");
                self.phase = Phase::Broken;
                self.signal.report_broken();
                return Ok(());
            }
        }
        if !back_end.has_records() {
            self.record = None;
        } else if self.record.is_none() {
            let settings = &self.shared.settings;
            self.record = back_end.new_record(settings.queue_count, settings.queue_size)?;
        }
        let Some(memory) = self.queues.first().map(|queue| queue.queue.memory()) else {
            // The driver has not enabled a queue.
            self.phase = Phase::Serving;
            return Ok(());
        };
        let no_interrupt = &self.shared.no_interrupt;
        let interrupts = self.queues.iter().map(|active| {
            let interrupt = active.interrupt_event()?;
            Ok(interrupt.unwrap_or_else(|| Arc::clone(no_interrupt)))
        });
        let interrupts: Result<Vec<_>, _> = interrupts.collect();
        let interrupts = interrupts.map_err(BackEndError::Host)?;
        let served = served_queues(&self.queues, &interrupts);
        let features = self.shared.features_of_back_end(self.features);
        back_end.start(features, memory, self.record.as_ref(), &served)?;
        self.phase = Phase::Serving;
        for queue in served {
            // The queue may contain chains whose notification an earlier back end has received.
            // The writes fail only if 2^64 - 1 events are pending.
            let _ = queue.notifications.write(1);
            if is_continued {
                // The previous back end may have returned chains without an interrupt.
                let _ = queue.interrupt.write(1);
            }
        }
        self.watch()
    }

    /// Connects to a new back end.
    fn connect(&mut self) -> Result<(), BackEndError> {
        let mut back_end = self.shared.connect_again(self.features)?;
        if self.shared.refresh_registers(&mut back_end)? {
            self.signal.configuration_changed();
        }
        self.back_end = Some(back_end);
        Ok(())
    }

    /// Watches the sockets of the back end.
    fn watch(&mut self) -> Result<(), BackEndError> {
        self.sockets.clear();
        let Some(back_end) = &self.back_end else {
            return Ok(());
        };
        let connection = &back_end.connection;
        let requests = connection.request_socket().map(|socket| (socket, REQUESTS));
        let sockets = [Some((connection.socket(), CONNECTION)), requests];
        for (socket, token) in sockets.into_iter().flatten() {
            let source = self.sources.add(Arc::clone(socket), token);
            self.sockets.push(source.map_err(BackEndError::Host)?);
        }
        Ok(())
    }

    /// Drops the connection after an error.
    fn lose(&mut self, error: &BackEndError) {
        if !self.is_loss_logged {
            let name = &self.shared.settings.name;
            log::warn!("lost the vhost-user back end of `{name}`, waiting for a new one: {error}");
            self.is_loss_logged = true;
        }
        self.sockets.clear();
        let back_end = self.back_end.take();
        if self.phase != Phase::Broken
            && back_end.is_some_and(|back_end| back_end.may_have_requests)
        {
            self.phase = Phase::Lost;
        }
    }

    /// Answers requests of the back end, and checks the connection.
    fn supervise(&mut self) -> Result<Progress, BackEndError> {
        let Some(back_end) = &mut self.back_end else {
            return Ok(Progress::Waiting);
        };
        let progress = back_end.connection.answer_requests();
        if back_end.connection.take_change() && self.shared.refresh_registers(back_end)? {
            self.signal.configuration_changed();
        }
        back_end.connection.check()?;
        Ok(progress)
    }

    /// Stops the back end. If that fails, or if the back end is already lost, the queues come to
    /// rest only if this loses no request.
    fn come_to_rest(&mut self) {
        if self.phase == Phase::Serving
            && let Some(back_end) = &mut self.back_end
        {
            let indices = self
                .queues
                .iter()
                .filter_map(|queue| u32::try_from(queue.index).ok());
            match back_end.stop(indices) {
                Ok(positions) => {
                    for (queue, position) in self.queues.iter_mut().zip(positions) {
                        queue.queue.continue_at(position);
                    }
                    self.phase = Phase::Resting;
                }
                Err(error) => self.lose(&error),
            }
        }
        if self.phase != Phase::Lost {
            return;
        }
        let is_abandoned = self.shared.is_abandoned.load(Ordering::Acquire);
        if continue_after_loss(&mut self.queues, is_abandoned).is_ok() {
            self.phase = Phase::Resting;
        }
    }
}

/// Returns the descriptions of the queues for the back end. `interrupts` contains the interrupt of
/// each queue.
fn served_queues<'queue>(
    queues: &'queue [ActiveQueue],
    interrupts: &'queue [Arc<EventFd>],
) -> Vec<ServedQueue<'queue>> {
    let queues = queues.iter().zip(interrupts);
    let served = queues.filter_map(|(active, interrupt)| {
        let state = active.queue.state()?;
        Some(ServedQueue {
            index: u32::try_from(active.index).ok()?,
            layout: state.layout,
            position: state.position,
            notifications: &active.notifications,
            interrupt,
        })
    });
    served.collect()
}

/// Moves each queue to the position after the last returned chain. `may_repeat` states that the
/// other chains can be taken again. Otherwise this fails unless there are none.
fn continue_after_loss(queues: &mut [ActiveQueue], may_repeat: bool) -> Result<(), Discontinuity> {
    for active in queues {
        let returned = active.queue.returned_position()?;
        active.queue.continue_at(returned);
        if !may_repeat && active.queue.end()? != returned {
            return Err(Discontinuity::NoRecord);
        }
    }
    Ok(())
}

impl Task for SessionTask {
    type Output = Vec<ActiveQueue>;

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        self.take_over();
        if self.is_stopping {
            self.come_to_rest();
            if self.phase != Phase::Lost {
                return Progress::Waiting;
            }
        }
        let progress = match self.phase {
            Phase::Broken => Progress::Waiting,
            Phase::Resting | Phase::Lost => self.start(),
            Phase::Serving => match self.supervise() {
                Ok(progress) => progress,
                Err(error) => {
                    self.lose(&error);
                    self.start()
                }
            },
        };
        if self.is_stopping {
            self.come_to_rest();
        }
        progress
    }

    fn begin_stop(&mut self) {
        self.is_stopping = true;
        self.come_to_rest();
    }

    fn cancel_stop(&mut self) {
        self.is_stopping = false;
    }

    fn is_idle(&self) -> bool {
        matches!(self.phase, Phase::Resting | Phase::Broken)
    }

    fn finish(self) -> Vec<ActiveQueue> {
        if self.origin.is_none() {
            let mut resting = self
                .shared
                .resting
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            resting.back_end = self.back_end;
            resting.record = self.record;
        }
        self.queues
    }
}
