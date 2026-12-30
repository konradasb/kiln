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

use std::io;
use std::os::unix::net::UnixStream;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use kiln_event_loop::{Progress, Source, Sources, Task, Token, Wakeup};
use kiln_memory::GuestMemory;
use kiln_virtio::network_queues::{CommandQueue, QueueRole, QueueRoles};
use kiln_virtio::{ActiveQueue, DriverSignal, QueueError, Session, SessionOrigin};
use vmm_sys_util::eventfd::EventFd;

use crate::BackEndError;
use crate::back_end::{BackEnd, RequestRecord, ServedQueue};
use crate::device::Shared;
use crate::kinds::is_in_order;
use crate::memory_updates::Progress as MemoryProgress;

/// The time between two attempts to connect.
const RETRY_INTERVAL: Duration = Duration::from_millis(100);

/// The token of the socket for requests of the front end, which only reports the end of the
/// connection.
const CONNECTION: Token = Token(0);

/// The token of the socket for requests of the back end.
const REQUESTS: Token = Token(1);

/// The token for new commands in the control queue.
const COMMANDS: Token = Token(2);

/// The task that supervises the back end during a session.
#[derive(Debug)]
pub(crate) struct SessionTask {
    /// The state of the device.
    shared: Arc<Shared>,
    /// The registration of the sockets.
    sources: Sources,
    /// The queues for the back end.
    queues: Vec<ActiveQueue>,
    /// The control queue of a network card, which the front end serves.
    commands: Option<CommandQueue>,
    /// The notifications of the control queue.
    _notifications: Option<Source<Arc<EventFd>>>,
    /// The queues that nothing serves with the features that the driver has accepted.
    unused: Vec<ActiveQueue>,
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
    pub(crate) fn new(session: Session, shared: Arc<Shared>, sources: Sources) -> io::Result<Self> {
        let pairs = shared.pairs.as_ref();
        let roles = pairs.map(|pairs| QueueRoles::new(pairs.count(), session.features));
        let mut queues = Vec::new();
        let mut unused = Vec::new();
        let mut commands = None;
        let mut notifications = None;
        for active in session.queues {
            match roles.map(|roles| roles.role_of(active.index)) {
                None | Some(QueueRole::Receive | QueueRole::Transmit) => queues.push(active),
                Some(QueueRole::Control) => {
                    let event = Arc::clone(&active.notifications);
                    notifications = Some(sources.add(event, COMMANDS)?);
                    commands = Some(CommandQueue::new(active));
                }
                Some(QueueRole::Unused) => unused.push(active),
            }
        }
        Ok(Self {
            shared,
            sources,
            queues,
            commands,
            _notifications: notifications,
            unused,
            features: session.features,
            signal: session.signal,
            origin: Some(session.origin),
            phase: Phase::Resting,
            is_stopping: false,
            back_end: None,
            record: None,
            sockets: Vec::new(),
            is_loss_logged: false,
        })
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
        let is_continued = self.phase == Phase::Lost;
        if is_continued {
            self.complete_write_log();
        }
        let Some(back_end) = &mut self.back_end else {
            return Ok(());
        };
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
            let record = back_end.new_record(settings.queue_count, settings.queue_size)?;
            self.record = Some(record);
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
        let served = served_queues(&self.queues, &interrupts, &self.shared);
        let features = self.shared.features_of_back_end(self.features);
        let updates = &self.shared.memory_updates;
        updates.report(MemoryProgress::Sending);
        let usage = updates.newest();
        back_end.start(features, (memory, usage), self.record.as_ref(), &served)?;
        updates.report(MemoryProgress::Used(usage.version));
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
        if let Some(back_end) = self.back_end.take()
            && back_end.may_have_requests
        {
            self.phase = Phase::Lost;
        }
        self.shared.memory_updates.report(MemoryProgress::Unused);
    }

    /// Completes the write log at the end of a loss.
    ///
    /// The lost back end may have ended between a write and its entry in the log. If it only did
    /// not respond in time, it may also have written after the loss, and without a log that began
    /// in the meantime. The log is therefore completed once the queues are used again or come to
    /// rest, and not at the time of the loss.
    fn complete_write_log(&self) {
        let memory = self.queues.first().map(|queue| queue.queue.memory());
        let log = memory.and_then(GuestMemory::write_log);
        if let Some(log) = log.filter(|_| self.shared.memory_updates.newest().is_logged) {
            log.count_all_as_written();
        }
    }

    /// Answers requests of the back end, passes changes in the use of the guest memory, and checks
    /// the connection.
    fn supervise(&mut self) -> Result<Progress, BackEndError> {
        let Some(back_end) = &mut self.back_end else {
            return Ok(Progress::Waiting);
        };
        let updates = &self.shared.memory_updates;
        let usage = updates.newest();
        if !back_end.uses_memory_as(usage)
            && let Some(active) = self.queues.first()
        {
            updates.report(MemoryProgress::Sending);
            let queues = self.queues.iter().filter_map(|active| {
                let index = u32::try_from(active.index).ok()?;
                Some((index, active.queue.state()?.layout))
            });
            back_end.change_memory(active.queue.memory(), usage, queues)?;
            updates.report(MemoryProgress::Used(usage.version));
        }
        let progress = back_end.connection.answer_requests();
        if back_end.connection.take_change() && self.shared.refresh_registers(back_end)? {
            self.signal.configuration_changed();
        }
        back_end.connection.check()?;
        Ok(progress)
    }

    /// Returns whether the registers have to be read again. The back end can report a change while
    /// the task waits for a reply. The socket does not wake up the task again in this case.
    fn progress_of_changes(&self) -> Progress {
        let back_end = self.back_end.as_ref();
        let has_change = back_end.is_some_and(|back_end| back_end.connection.has_change());
        Progress::with(has_change && self.phase == Phase::Serving)
    }

    /// Executes a bounded number of commands of the driver. The driver does not wait for a lost
    /// back end, because the next one starts with the selected queue pairs.
    fn serve_commands(&mut self) -> Progress {
        let Some(commands) = &mut self.commands else {
            return Progress::Waiting;
        };
        let (shared, queues) = (&self.shared, &self.queues);
        let mut serving = match self.phase {
            Phase::Serving => self.back_end.as_mut(),
            Phase::Resting | Phase::Lost | Phase::Broken => None,
        };
        let mut failure = None;
        let result = commands.serve(|count| {
            let Some(pairs) = &shared.pairs else {
                return false;
            };
            let previous = pairs.selected();
            if !pairs.select(count) {
                return false;
            }
            if previous != count
                && let Some(back_end) = &mut serving
            {
                let unchanged = previous.min(count);
                let changed = queues.iter().filter_map(|queue| {
                    let index = u32::try_from(queue.index).ok()?;
                    let is_changed = index / 2 >= unchanged.into();
                    is_changed.then_some((index, pairs.is_selected(queue.index)))
                });
                if let Err(error) = back_end.enable(changed) {
                    failure = Some(error);
                    serving = None;
                }
            }
            true
        });
        if let Some(error) = failure {
            self.lose(&error);
            // The next run connects again.
            return Progress::More;
        }
        match result {
            Ok(has_more) => Progress::with(has_more),
            Err(error) => {
                let name = &self.shared.settings.name;
                log::warn!("the driver of `{name}` violated the virtio protocol: {error}");
                self.signal.report_broken();
                // The back end continues with its queues until the driver resets the device.
                let commands = self.commands.take().map(CommandQueue::into_queue);
                self.unused.extend(commands);
                Progress::Waiting
            }
        }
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
                    self.shared.memory_updates.report(MemoryProgress::Unused);
                }
                Err(error) => self.lose(&error),
            }
        }
        if self.phase != Phase::Lost {
            return;
        }
        let is_abandoned = self.shared.is_abandoned.load(Ordering::Acquire);
        if continue_after_loss(&mut self.queues, is_abandoned).is_ok() {
            self.complete_write_log();
            self.phase = Phase::Resting;
        }
    }
}

/// Returns the descriptions of the queues for the back end. `interrupts` contains the interrupt of
/// each queue.
fn served_queues<'queue>(
    queues: &'queue [ActiveQueue],
    interrupts: &'queue [Arc<EventFd>],
    shared: &Shared,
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
            is_enabled: shared.is_selected(active.index),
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
            return progress;
        }
        let of_commands = self.serve_commands();
        progress.and(of_commands).and(self.progress_of_changes())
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
        let commands = self.commands.map(CommandQueue::into_queue);
        let others = commands.into_iter().chain(self.unused);
        self.queues.into_iter().chain(others).collect()
    }
}
