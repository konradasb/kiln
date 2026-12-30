//! The console of a machine, as configured in the spec.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use kiln_devices::SerialState;
use kiln_event_loop::{RunningTask, StartingWorker, Worker};
use kiln_rate_limit::{RateLimit, RateLimits};
use kiln_spec::{SerialOutput, SerialSpec};
use kiln_units::ByteSize;
use rustix::fs::{Mode, OFlags};

use super::MachineError;
use super::board::Board;
use super::passed_files::{PassedFiles, Use};
use crate::console::{
    AttachError, ConsoleClient, ConsoleFiles, ConsoleOutput, ConsolePeer, ConsoleTask, GuestSide,
    NoPeer,
};
use crate::events::EventSender;
use crate::regular_files::open_for_output;

/// The time limit for writing the last output.
const LAST_OUTPUT_DEADLINE: Duration = Duration::from_secs(1);

/// The console of a machine.
///
/// The worker thread may be blocked in a write for any time, for example to a pipe whose reader has
/// stopped reading. No method waits for it longer than [`LAST_OUTPUT_DEADLINE`].
pub(super) struct ConnectedConsole {
    /// The state shared with the console task, through which clients attach.
    guest: Arc<GuestSide>,
    /// The rate limits for output.
    limits: RateLimits,
    /// The task, until the drop.
    task: Option<RunningTask<()>>,
    /// The channel for the end of the last output, if the task has exceeded the time limit.
    late: Option<Receiver<()>>,
    /// The worker thread. It is dropped after the task.
    worker: Worker,
}

/// Starts the worker thread of a console, without waiting for it.
///
/// # Errors
///
/// Fails if the host cannot create a thread.
pub(super) fn console_worker() -> Result<StartingWorker, MachineError> {
    Worker::start_in_background("console").map_err(MachineError::exhausted("to start a thread"))
}

impl ConnectedConsole {
    /// Adds a serial port with this state to a machine, and connects it to the files. Returns
    /// `None` without files. Starts a worker thread if `worker` is `None`.
    pub(super) fn new(
        board: &mut Board,
        files: Option<ConsoleFiles>,
        worker: Option<StartingWorker>,
        events: &EventSender,
        state: SerialState,
        limits: RateLimits,
    ) -> Result<Option<Self>, MachineError> {
        let Some(files) = files else {
            board.add_serial(Box::new(NoPeer), state)?;
            return Ok(None);
        };
        let guest = GuestSide::new().map_err(MachineError::exhausted(
            "to create an event file descriptor",
        ))?;
        let guest = Arc::new(guest);
        let serial = board.add_serial(Box::new(ConsolePeer(Arc::clone(&guest))), state)?;
        let worker = worker.map_or_else(console_worker, Ok)?.wait();
        let worker = worker.map_err(MachineError::exhausted("to start a thread"))?;
        let task = worker.run(|sources| {
            let (guest, limits) = (Arc::clone(&guest), limits.clone());
            ConsoleTask::new(serial, guest, files, limits, events.clone(), sources)
        });
        let task = task.map_err(MachineError::exhausted("to duplicate a file descriptor"))?;
        Ok(Some(Self {
            guest,
            limits,
            task: Some(task),
            late: None,
            worker,
        }))
    }

    /// Connects the next guest, after [`Self::stop`]. Its output follows that of the previous
    /// guest, even if this has not been written yet.
    pub(super) fn start(&mut self) {
        self.late = None;
        self.guest.work();
    }

    /// Waits until all output of the guest has been written, up to the time limit, and detaches all
    /// clients.
    pub(super) fn stop(&mut self) {
        self.late = within_deadline(self.guest.rest());
    }

    /// Changes the rate limit.
    pub(super) fn change_limit(&self, limit: RateLimit) {
        self.limits.own().change(limit);
        self.limits.end_pause();
        if let Some(task) = &self.task {
            task.wake();
        }
    }

    /// Attaches a client.
    pub(super) fn attach(&self, client: ConsoleClient) -> Result<(), AttachError> {
        self.guest.attach(client)
    }
}

impl Drop for ConnectedConsole {
    fn drop(&mut self) {
        let Some(task) = self.task.take() else {
            return;
        };
        let end = task.stop();
        let is_late = match &self.late {
            // The time limit has already passed.
            Some(late) => late.try_recv().is_err(),
            None => false,
        };
        if is_late || within_deadline(end).is_some() {
            // The rest of the output is written if this process continues for long enough.
            self.worker.detach();
        }
    }
}

/// Waits for a message of the task up to the time limit. Returns the channel if it has not arrived.
fn within_deadline(done: Receiver<()>) -> Option<Receiver<()>> {
    // The task drops the sender only if it has ended, and then nothing remains to be written.
    let is_late = done.recv_timeout(LAST_OUTPUT_DEADLINE) == Err(RecvTimeoutError::Timeout);
    if is_late {
        log::warn!("the last console output was not written in time");
    }
    is_late.then_some(done)
}

/// Opens the console files of a spec. Returns `None` if the spec disables the console. `terminal`
/// contains the files for a terminal.
pub(super) fn open_console(
    spec: &SerialSpec,
    terminal: Option<ConsoleFiles>,
    passed: &PassedFiles,
) -> Result<Option<ConsoleFiles>, MachineError> {
    Ok(match spec.output {
        SerialOutput::Terminal => terminal,
        SerialOutput::File => Some(open_output(spec, |path, keep| {
            output_file(path, keep, passed)
        })?),
        SerialOutput::Fifo => {
            // Kiln needs both ends of the FIFO in non-blocking mode, so it opens the FIFO again.
            let open = |path: &Path, _| ConsoleOutput::fifo(&passed.reopenable(path, Use::Write)?);
            Some(open_output(spec, open)?)
        }
        SerialOutput::None => None,
    })
}

/// Opens a file for output, which is appended.
fn output_file(
    path: &Path,
    keep: Option<ByteSize>,
    passed: &PassedFiles,
) -> io::Result<ConsoleOutput> {
    let file = match passed.duplicate(path)? {
        Some(file) => file.into(),
        None => open_for_output(path, OFlags::APPEND, Mode::from_raw_mode(0o666))?,
    };
    ConsoleOutput::file(file, keep)
}

/// Returns a console with the output in the spec and without input.
fn open_output(
    spec: &SerialSpec,
    open: impl FnOnce(&Path, Option<ByteSize>) -> io::Result<ConsoleOutput>,
) -> Result<ConsoleFiles, MachineError> {
    // A valid spec contains the path.
    let path = spec.path.as_deref().unwrap_or(Path::new(""));
    let output = open(path, spec.keep).map_err(|source| MachineError::OpenConsole {
        path: path.to_owned(),
        source,
    })?;
    Ok(ConsoleFiles {
        input: None,
        output,
        end_key: None,
        written: None,
    })
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Read, pipe};
    use std::os::fd::OwnedFd;
    use std::time::Instant;

    use kiln_bus::BusDevice;
    use kiln_devices::{InterruptLine, Serial};
    use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};

    use super::*;
    use crate::events::machine_events;

    #[derive(Debug)]
    struct NoInterrupt;

    impl InterruptLine for NoInterrupt {
        fn raise(&self) {}
    }

    /// Returns whether an event file descriptor is signalled within this time.
    fn is_signalled(event: &OwnedFd, timeout: Duration) -> bool {
        let timeout = Timespec::try_from(timeout).unwrap();
        poll(&mut [PollFd::new(event, PollFlags::IN)], Some(&timeout)).unwrap() > 0
    }

    #[test]
    fn a_stalled_reader_delays_the_end_only_up_to_the_time_limit() {
        let (mut printed, output) = pipe().unwrap();
        let output = File::from(OwnedFd::from(output));
        let written = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
        let files = ConsoleFiles {
            input: None,
            output: ConsoleOutput::file(output, None).unwrap(),
            end_key: None,
            written: Some(written.try_clone().unwrap()),
        };
        let guest = Arc::new(GuestSide::new().unwrap());
        let peer = Box::new(ConsolePeer(Arc::clone(&guest)));
        let serial = Serial::new(SerialState::default(), peer, Box::new(NoInterrupt));
        let serial = Arc::new(serial);
        let (sender, _events) = machine_events().unwrap();
        let limits = RateLimits::default();
        let worker = Worker::start("test").unwrap();
        let (port, side) = (Arc::clone(&serial), Arc::clone(&guest));
        let task = worker
            .run(|sources| {
                ConsoleTask::new(port, side, files, RateLimits::default(), sender, sources)
            })
            .unwrap();
        let mut console = ConnectedConsole {
            guest,
            limits,
            task: Some(task),
            late: None,
            worker,
        };
        // The pipe holds much less than this.
        let count = 512 << 10;
        for _ in 0..count {
            serial.write(0, b"x");
        }
        let started = Instant::now();
        console.stop();
        // The second wait would exceed the time limit.
        drop(console);
        let elapsed = started.elapsed();
        assert!(elapsed >= LAST_OUTPUT_DEADLINE, "{elapsed:?}");
        assert!(elapsed < 2 * LAST_OUTPUT_DEADLINE, "{elapsed:?}");
        assert!(!is_signalled(&written, Duration::ZERO));
        // A slow reader still receives everything, and the thread then ends.
        let mut seen = Vec::new();
        printed.read_to_end(&mut seen).unwrap();
        assert_eq!(seen.len(), count);
        assert!(is_signalled(&written, Duration::from_secs(5)));
    }
}
