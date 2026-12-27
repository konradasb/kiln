//! The console of a machine, as configured in the spec.

use std::fs::OpenOptions;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kiln_devices::{Serial, SerialState};
use kiln_event_loop::{RunningTask, StartingWorker, Worker};
use kiln_rate_limit::{RateLimit, RateLimits};
use kiln_spec::{SerialOutput, SerialSpec};
use kiln_units::ByteSize;

use super::MachineError;
use super::board::Board;
use super::passed_files::{PassedFiles, Use};
use crate::console::{
    AttachError, ConsoleClient, ConsoleFiles, ConsoleOutput, ConsolePeer, ConsoleTask, GuestSide,
    NoPeer,
};
use crate::events::EventSender;

/// The time limit for writing the last output.
const LAST_OUTPUT_DEADLINE: Duration = Duration::from_secs(1);

/// The console of a machine.
pub(super) struct ConnectedConsole {
    /// The serial port of the guest.
    serial: Arc<Serial>,
    /// The state shared with the console task, through which clients attach.
    guest: Arc<GuestSide>,
    /// The files. The task has duplicates, so that it can be started again.
    files: ConsoleFiles,
    /// The rate limits for output.
    limits: RateLimits,
    /// The receiver of the user's requests.
    events: EventSender,
    /// The task, while the machine is powered on.
    task: Option<RunningTask<()>>,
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
        let mut console = Self {
            serial: board.add_serial(Box::new(ConsolePeer(Arc::clone(&guest))), state)?,
            guest,
            files,
            limits,
            events: events.clone(),
            task: None,
            worker: worker
                .map_or_else(console_worker, Ok)?
                .wait()
                .map_err(MachineError::exhausted("to start a thread"))?,
        };
        console.start()?;
        Ok(Some(console))
    }

    /// Starts the task.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of open files.
    pub(super) fn start(&mut self) -> Result<(), MachineError> {
        let start = |files| {
            self.worker.run(|sources| {
                let (serial, guest) = (Arc::clone(&self.serial), Arc::clone(&self.guest));
                let (limits, events) = (self.limits.clone(), self.events.clone());
                ConsoleTask::new(serial, guest, files, limits, events, sources)
            })
        };
        let task = self.files.try_clone().and_then(start);
        self.task = Some(task.map_err(MachineError::exhausted("to duplicate a file descriptor"))?);
        Ok(())
    }

    /// Stops the task after all output of the guest has been written, and detaches all clients.
    pub(super) fn stop(&mut self) {
        // The task ends only after its last write.
        if let Some(task) = self.task.take()
            && task.stop().recv_timeout(LAST_OUTPUT_DEADLINE).is_err()
        {
            log::warn!("the last console output was not written in time");
        }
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
        self.stop();
    }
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
        None => OpenOptions::new().create(true).append(true).open(path)?,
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
    })
}
