//! The console: the host side of the guest's serial port.
//!
//! The console has a separate worker thread, because reads and writes of a terminal, a pipe or a
//! file can block. Neither the guest nor any device waits for this thread: output is buffered in
//! the meantime, up to a limit.
//!
//! API clients can also attach to the console.

mod clients;
mod output;
mod pending_output;
mod unwritten_output;

use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::mem;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kiln_devices::{OutputBuffer, Serial, SerialPeer};
use kiln_event::Event;
use kiln_event_loop::{Progress, Source, Sources, Task, Token, Wakeup};
use kiln_rate_limit::RateLimits;
use kiln_units::ByteSize;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::retry_on_intr;

use crate::MachineEvent;
use crate::events::EventSender;
pub use clients::{AttachError, ConsoleClient};
use clients::{Clients, Entrance};
pub use output::ConsoleOutput;
use output::OutputWriter;

/// The capacity of the output buffer between the guest and the console thread, in bytes.
const OUTPUT_CAPACITY: usize = 1 << 20;

/// The maximum size of the input that waits for the guest, in bytes.
const INPUT_CAPACITY: usize = 4096;

/// The maximum size of one read of input, in bytes.
const READ_SIZE: usize = 256;

/// The maximum number of reads of input before the next check for output.
const READS_AT_ONCE: usize = 16;

/// The time limit for clients, a FIFO and a terminal to receive the last output.
const LAST_OUTPUT_DEADLINE: Duration = Duration::from_millis(500);

/// The guest has printed output or has space for input, or a client has arrived.
const GUEST: Token = Token(0);

/// The input file may be readable.
const INPUT: Token = Token(1);

/// The connection of a client is ready.
const CLIENTS: Token = Token(2);

/// The output FIFO or terminal has space again.
const OUTPUT: Token = Token(3);

/// The files of a console. Reads and writes of these files may block.
#[derive(Debug)]
pub struct ConsoleFiles {
    /// The source of the guest's input, if any.
    pub input: Option<File>,
    /// The destination of the guest's output.
    pub output: ConsoleOutput,
    /// The input byte that requests the end of the VM, if any. The guest does not receive this
    /// byte.
    pub end_key: Option<u8>,
    /// The event to signal after the last write, if the caller waits for it. This can be long after
    /// the end of the VM, if the reader of a pipe is slow.
    pub written: Option<Event>,
}

impl ConsoleFiles {
    /// Returns the file descriptors.
    pub(crate) fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        let input = self.input.iter().map(AsFd::as_fd);
        input.chain([self.output.as_fd()])
    }
}

/// The state that the console task shares with the serial port and with the thread that attaches
/// clients.
#[derive(Debug)]
pub(crate) struct GuestSide {
    /// The output of the guest.
    output: OutputBuffer,
    /// The clients that wait for admission.
    entrance: Entrance,
    /// Whether the task works.
    duty: Mutex<Duty>,
    /// Wakes up the task.
    event: Arc<Event>,
}

/// Whether the console task works, as requested by the control thread.
///
/// The task may be blocked in a write for any time, so the control thread never waits for it
/// without a limit. A guest can therefore start while the last output of the previous one is still
/// being written. The task is the same for all guests of a VM, which preserves the order of their
/// output.
#[derive(Debug, Default)]
struct Duty {
    /// Whether the task rests until the next start of a guest.
    is_resting: bool,
    /// Receives a message when the output of the stopped guest has been written.
    at_rest: Option<Sender<()>>,
}

impl GuestSide {
    /// Returns a state without output.
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self {
            output: OutputBuffer::new(OUTPUT_CAPACITY),
            entrance: Entrance::default(),
            duty: Mutex::default(),
            event: Arc::new(Event::new()?),
        })
    }

    /// Attaches a client to the console.
    pub(crate) fn attach(&self, client: ConsoleClient) -> Result<(), AttachError> {
        self.entrance.arrive(client)?;
        self.wake();
        Ok(())
    }

    /// Asks the task to write the remaining output, to detach all clients, and to rest. The
    /// returned channel then receives a message.
    #[must_use = "the task continues to write for some time"]
    pub(crate) fn rest(&self) -> Receiver<()> {
        let (sender, is_done) = channel();
        *self.duty() = Duty {
            is_resting: true,
            at_rest: Some(sender),
        };
        self.wake();
        is_done
    }

    /// Ends the rest of the task. If the task has not begun to rest, its clients stay attached.
    pub(crate) fn work(&self) {
        *self.duty() = Duty::default();
        self.wake();
    }

    /// Returns whether the task works. No thread panics while it holds the lock, so a poisoned
    /// lock is valid.
    fn duty(&self) -> MutexGuard<'_, Duty> {
        self.duty.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes up the task.
    fn wake(&self) {
        self.event.signal();
    }
}

/// The peer of a serial port with a console.
#[derive(Debug)]
pub(crate) struct ConsolePeer(pub(crate) Arc<GuestSide>);

impl SerialPeer for ConsolePeer {
    fn take(&self, byte: u8) {
        if self.0.output.push(byte) {
            self.0.wake();
        }
    }

    fn has_room(&self) {
        self.0.wake();
    }
}

/// The peer of a serial port without a console.
#[derive(Debug)]
pub(crate) struct NoPeer;

impl SerialPeer for NoPeer {
    fn take(&self, _byte: u8) {}

    fn has_room(&self) {}
}

/// The task that transfers bytes between a serial port, files and clients.
pub(crate) struct ConsoleTask {
    /// The serial port.
    serial: Arc<Serial>,
    /// The state shared with the serial port.
    guest: Arc<GuestSide>,
    /// The registration of the wake-up event.
    _wakeups: Source<Arc<Event>>,
    /// The input file, until its end.
    input: Option<InputFile>,
    /// Input for which the guest had no space.
    waiting: Vec<u8>,
    /// Whether the clients are the first to use free space for input, because the input file used
    /// all of it before.
    clients_first: bool,
    /// The output file.
    output: OutputWriter,
    /// Whether a write has failed. The output of the current guest is then dropped.
    has_failed: bool,
    /// The rate limits for output. Excess output stays in the buffer, which drops the oldest bytes.
    limits: RateLimits,
    /// The attached clients.
    clients: Clients,
    /// The input byte that requests the end of the VM.
    end_key: Option<u8>,
    /// The receiver of that request.
    events: EventSender,
    /// The event to signal after the last write, if any.
    written: Option<Event>,
}

/// An input file.
enum InputFile {
    /// A file that the event loop can monitor.
    Announced(Source<File>),
    /// A file that is always readable, such as a regular file or `/dev/null`.
    AlwaysReady(File),
}

impl InputFile {
    /// Returns an input file, monitored by the event loop if possible.
    fn new(file: File, sources: &Sources) -> io::Result<Self> {
        let handle = file.try_clone()?;
        match sources.add(file, INPUT) {
            Ok(source) => Ok(Self::Announced(source)),
            // Linux refuses such a file with the first error, and macOS refuses some devices, such
            // as `/dev/null`, with the second one.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::PermissionDenied | ErrorKind::InvalidInput
                ) =>
            {
                Ok(Self::AlwaysReady(handle))
            }
            Err(error) => Err(error),
        }
    }

    /// Returns the file.
    fn file(&self) -> &File {
        match self {
            Self::Announced(source) => source,
            Self::AlwaysReady(file) => file,
        }
    }

    /// Reads the available input without blocking. Returns `None` if there is none yet, and an
    /// empty vector at the end of the file.
    fn read(&self) -> io::Result<Option<Vec<u8>>> {
        // The open file description is shared with other processes, such as the user's shell.
        // `O_NONBLOCK` would affect these processes too.
        let mut files = [PollFd::new(self.file(), PollFlags::IN)];
        // A signal can interrupt the call although it does not wait.
        if retry_on_intr(|| poll(&mut files, Some(&Timespec::default())))? == 0 {
            return Ok(None);
        }
        let mut bytes = vec![0; READ_SIZE];
        let count = self.file().read(&mut bytes)?;
        bytes.truncate(count);
        Ok(Some(bytes))
    }
}

impl ConsoleTask {
    /// Returns the task for a serial port whose peer is a [`ConsolePeer`] with the state `guest`.
    pub(crate) fn new(
        serial: Arc<Serial>,
        guest: Arc<GuestSide>,
        files: ConsoleFiles,
        limits: RateLimits,
        events: EventSender,
        sources: &Sources,
    ) -> io::Result<Self> {
        let input = files.input.map(|file| InputFile::new(file, sources));
        Ok(Self {
            serial,
            _wakeups: sources.add_event(Arc::clone(&guest.event), GUEST)?,
            guest,
            input: input.transpose()?,
            waiting: Vec::new(),
            clients_first: false,
            output: OutputWriter::new(files.output, sources, OUTPUT)?,
            has_failed: false,
            limits,
            clients: Clients::new(sources.clone(), CLIENTS),
            end_key: files.end_key,
            events,
            written: files.written,
        })
    }

    /// Writes the output of the guest, unless a rate limit applies.
    fn write_limited_output(&mut self) -> Progress {
        if let Some(time) = self.limits.paused_until() {
            // The limits do not apply to the greeting of a new client, and already include the
            // output that a client has not received yet.
            self.clients.send_pending(&self.guest.entrance);
            return Progress::Paused(time);
        }
        let size = self.write_output();
        self.limits.spend(size);
        Progress::Waiting
    }

    /// Writes the output of the guest, and returns its size. This may block.
    fn write_output(&mut self) -> ByteSize {
        let taken = self.guest.output.take();
        let size = ByteSize::from_bytes(u64::try_from(taken.bytes.len()).unwrap_or(u64::MAX));
        // Clients come first, because they never block this thread.
        let entrance = &self.guest.entrance;
        self.clients.print(taken.lost, &taken.bytes, entrance);
        if !self.has_failed
            && let Err(error) = self.output.print(taken.lost, &taken.bytes)
        {
            log::warn!("cannot write the console output, which is dropped from now on: {error}");
            self.has_failed = true;
        }
        size
    }

    /// Writes the output of a stopped guest, and detaches all clients.
    fn write_last_output(&mut self) {
        // The last lines are the most important ones, so the rate limits do not apply to them.
        self.clients.admit(&self.guest.entrance);
        self.write_output();
        let deadline = Instant::now() + LAST_OUTPUT_DEADLINE;
        self.clients.finish(deadline, &self.guest.entrance);
        if !mem::take(&mut self.has_failed) {
            self.output.finish(deadline);
        }
    }

    /// Passes input to the guest. Returns whether there was any input, because there may be more in
    /// that case.
    fn move_input(&mut self) -> bool {
        self.give_waiting();
        let (is_from_file, is_from_client);
        // With an end key, the file is always read first, because its excess input is dropped.
        if self.clients_first && self.end_key.is_none() {
            is_from_client = self.read_clients();
            is_from_file = self.read_file();
        } else {
            is_from_file = self.read_file();
            is_from_client = self.read_clients();
        }
        if is_from_file != is_from_client {
            self.clients_first = is_from_file;
        }
        self.give_waiting();
        is_from_file || is_from_client
    }

    /// Reads input from the clients. Returns whether there was any.
    fn read_clients(&mut self) -> bool {
        let entrance = &self.guest.entrance;
        self.clients
            .read(&mut self.waiting, INPUT_CAPACITY, entrance)
    }

    /// Reads input from the file. Returns whether there was any.
    fn read_file(&mut self) -> bool {
        let room = INPUT_CAPACITY.saturating_sub(self.waiting.len());
        let is_full = room < READ_SIZE;
        // With an end key, the file must be read even if the guest does not read its input, and
        // excess input is dropped. Without an end key, excess input stays in the file.
        if is_full && self.end_key.is_none() {
            return false;
        }
        let Some(input) = &self.input else {
            return false;
        };
        let mut bytes = match input.read() {
            Ok(Some(bytes)) if !bytes.is_empty() => bytes,
            Ok(None) => return false,
            // An error is also the end, for example for a closed terminal.
            Ok(Some(_)) | Err(_) => {
                self.input = None;
                return false;
            }
        };
        if let Some(position) = bytes.iter().position(|byte| Some(*byte) == self.end_key) {
            bytes.truncate(position);
            self.events.send(MachineEvent::EndKey);
        }
        self.waiting.extend(bytes.iter().take(room));
        true
    }

    /// Passes as much waiting input to the guest as the serial port accepts.
    fn give_waiting(&mut self) {
        let count = self.serial.receive(&self.waiting);
        self.waiting.drain(..count);
    }
}

impl Task for ConsoleTask {
    type Output = ();

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        let at_rest = self.guest.duty().at_rest.take();
        if let Some(at_rest) = at_rest {
            self.write_last_output();
            // The input was for the stopped guest. The next one could take it for a command.
            self.waiting.clear();
            // The receiver no longer exists after the time limit, or if the next guest has started.
            let _ = at_rest.send(());
        }
        if self.guest.duty().is_resting {
            return Progress::Waiting;
        }
        self.clients.admit(&self.guest.entrance);
        let output = self.write_limited_output();
        let has_more = (0..READS_AT_ONCE).all(|_| self.move_input());
        Progress::with(has_more).and(output)
    }

    fn finish(mut self) {
        self.write_last_output();
        if let Some(written) = self.written {
            written.signal();
        }
    }
}

impl AsFd for InputFile {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file().as_fd()
    }
}

impl AsRawFd for InputFile {
    fn as_raw_fd(&self) -> RawFd {
        self.file().as_raw_fd()
    }
}

/// Returns the note that replaces dropped output.
fn loss_note(lost: u64) -> String {
    format!("\r\n[kiln: {lost} bytes of output were dropped]\r\n")
}

#[cfg(test)]
mod tests;
