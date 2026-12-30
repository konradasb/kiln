//! A running command, with the transfer of its input and output.
//!
//! A single thread waits for all events. While the command does not read its input, the agent reads
//! no further messages from the host. It therefore never buffers more than one message, except for
//! the last messages of a client that has left.

mod groups;

use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::process::ExitStatusExt;
use std::process::{self, Child, ExitStatus};
use std::thread::sleep;
use std::time::{Duration, Instant};

use kiln_agent_protocol::{
    AttachedProgram, Control, Ending, FromGuest, FromHost, MAX_CONTENT_SIZE, ProtocolError, Reason,
    TerminalSize,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process, kill_process_group, pidfd_open};

use crate::command::launcher::Launch;
use crate::command::streams::{Streams, resize};
use crate::init::power_button;
use crate::service::ServiceError;

/// The end-of-input character of a terminal (Ctrl-D).
const END_OF_INPUT: u8 = 4;

/// The time between `SIGTERM` and `SIGKILL` after the host has disconnected.
const GRACE: Duration = Duration::from_secs(5);

/// The time between two searches for the remaining processes of a command.
const SEARCH_INTERVAL: Duration = Duration::from_millis(50);

/// The maximum number of output messages after a command has exited. Its background processes may
/// otherwise write output indefinitely.
const MAX_LAST_MESSAGES: usize = 32;

/// The events of a connection that the host has closed.
const GONE: PollFlags = PollFlags::RDHUP.union(PollFlags::HUP).union(PollFlags::ERR);

/// The role of a command in the guest.
#[derive(Debug)]
pub(crate) enum Role {
    /// A client has requested the command. Signals are for all of its processes.
    Requested,
    /// The command is the program of the image. As in a container, only its first process receives
    /// signals, and forwards them if necessary.
    Main {
        /// The signal that requests its end.
        stop_signal: Signal,
        /// The devices that can have a power button.
        input_devices: Vec<File>,
    },
}

/// The receivers of the output of a command, and the sources of its events.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Peers<'a> {
    /// The connection to the host, which also sends input and signals.
    pub(crate) host: Option<&'a File>,
    /// The serial console, for output only.
    pub(crate) console: Option<&'a File>,
    /// A file that is readable when a client wants to attach to the command.
    pub(crate) arrivals: Option<BorrowedFd<'a>>,
}

/// A running command.
#[derive(Debug)]
pub(crate) struct Session {
    /// The role.
    role: Role,
    /// The process.
    child: Child,
    /// The ID of the process, which is also the ID of its session and process group.
    id: Pid,
    /// The pidfd, which becomes readable when the process exits.
    process: OwnedFd,
    /// The input and output streams.
    streams: Streams,
    /// Input that the command has not read yet.
    waiting: Vec<u8>,
    /// The state of the input.
    input: InputState,
}

/// The state of the input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InputState {
    /// The host may send more.
    Open,
    /// The host has sent the end of the input. Buffered input may remain.
    Ending,
}

/// An event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    /// The host has sent a message.
    Message,
    /// The host has closed the connection.
    HostGone,
    /// The command can receive input.
    Input,
    /// Standard output is available.
    Output,
    /// Standard error is available.
    ErrorOutput,
    /// A client wants to attach to the command.
    Arrival,
    /// The input device with this index has events.
    Device(usize),
    /// The command has exited.
    Ended,
}

impl Session {
    /// Starts a command.
    pub(crate) fn start(launch: &Launch<'_>, role: Role) -> Result<Self, ServiceError> {
        Self::of_process(launch.process(), launch.command.terminal, role)
    }

    /// Starts a process, and connects its input and output.
    pub(crate) fn of_process(
        mut process: process::Command,
        terminal: Option<TerminalSize>,
        role: Role,
    ) -> Result<Self, ServiceError> {
        // Without its own message, a guest without `/dev/pts` would appear to lack the program.
        let streams = Streams::new(&mut process, terminal).map_err(|error| {
            let action = match terminal {
                Some(_) => "create a terminal, which needs a mounted /dev/pts",
                None => "create a pipe",
            };
            ServiceError::new(Reason::Failed, format!("cannot {action}: {error}"))
        })?;
        let refused = |error: io::Error| ServiceError::refused("start a process", &error);
        let mut child = process.spawn().map_err(refused)?;
        // This closes the ends of the pipes that belong to the command.
        drop(process);
        let id = Pid::from_child(&child);
        let process = pidfd_open(id, PidfdFlags::empty()).map_err(|error| {
            let _ = child.kill().and_then(|()| child.wait());
            refused(error.into())
        })?;
        Ok(Self {
            role,
            child,
            id,
            process,
            streams,
            waiting: Vec::new(),
            input: InputState::Open,
        })
    }

    /// Transfers input and output until the command exits. If the host disconnects, the command is
    /// terminated.
    pub(crate) fn serve(mut self, connection: &File) -> Result<Ending, ServiceError> {
        let peers = Peers {
            host: Some(connection),
            console: None,
            arrivals: None,
        };
        let result = loop {
            // No client can arrive, so the first result is the only one.
            if let Some(result) = self.exchange(peers).transpose() {
                break result;
            }
        };
        if result.is_err() {
            self.end(GRACE);
        }
        result
    }

    /// Returns the properties of the command for a client that attaches to it.
    pub(crate) fn properties(&self) -> AttachedProgram {
        AttachedProgram {
            has_terminal: self.streams.terminal.is_some(),
            accepts_input: self.streams.input.is_some() && self.input == InputState::Open,
        }
    }

    /// Changes the size of the terminal, if the command has one.
    pub(crate) fn resize(&self, size: TerminalSize) -> Result<(), ServiceError> {
        let terminal = self.streams.terminal.as_ref();
        let resized = terminal.map_or(Ok(()), |terminal| resize(terminal, size));
        resized.map_err(|error| ServiceError::refused("resize the terminal", &error))
    }

    /// Closes the standard input of the command once the command has read the buffered input.
    pub(crate) fn end_input(&mut self) {
        self.input = InputState::Ending;
        self.feed();
    }

    /// Transfers input and output until the command exits. Returns `None` earlier if a client wants
    /// to attach to the command. After an error, the command continues.
    pub(crate) fn exchange(&mut self, peers: Peers<'_>) -> Result<Option<Ending>, ServiceError> {
        let result = self.transfer(peers);
        // The program of the image continues without its client, so it receives the input that the
        // client has sent before it left. Any other command is terminated.
        if result.is_err()
            && matches!(self.role, Role::Main { .. })
            && let Some(connection) = peers.host
            && has_left(connection)
        {
            self.receive_rest(connection);
        }
        result
    }

    /// Transfers input and output for [`exchange`](Self::exchange).
    fn transfer(&mut self, peers: Peers<'_>) -> Result<Option<Ending>, ServiceError> {
        loop {
            let events = self
                .wait(peers)
                .map_err(|error| ServiceError::refused("wait for the command", &error))?;
            for event in events {
                match event {
                    Event::HostGone => return Err(host_gone()),
                    Event::Message => {
                        if let Some(connection) = peers.host
                            && self.receive(connection)? == Received::End
                        {
                            return Err(host_gone());
                        }
                    }
                    Event::Input => self.feed(),
                    Event::Output => {
                        forward(&mut self.streams.output, FromGuest::Output, peers)?;
                    }
                    Event::ErrorOutput => {
                        let stream = &mut self.streams.error_output;
                        forward(stream, FromGuest::ErrorOutput, peers)?;
                    }
                    Event::Arrival => return Ok(None),
                    Event::Device(index) => self.read_device(index),
                    Event::Ended => return self.conclude(peers).map(Some),
                }
            }
        }
    }

    /// Waits for events.
    fn wait(&self, peers: Peers<'_>) -> io::Result<Vec<Event>> {
        // A closed connection is detected even while no messages are read.
        let mut awaited = PollFlags::RDHUP;
        if self.waiting.is_empty() {
            awaited |= PollFlags::IN;
        }
        let input = self.streams.input.as_ref();
        let input = input.filter(|_| !self.waiting.is_empty());
        let output = self.streams.output.as_ref();
        let error_output = self.streams.error_output.as_ref();
        let mut sources = Vec::new();
        let host = peers.host;
        sources.extend(host.map(|file| (Event::Message, PollFd::new(file, awaited))));
        let arrivals = peers.arrivals;
        sources.extend(arrivals.map(|file| {
            (
                Event::Arrival,
                PollFd::from_borrowed_fd(file, PollFlags::IN),
            )
        }));
        sources.extend(output.map(|file| (Event::Output, PollFd::new(file, PollFlags::IN))));
        sources.extend(
            error_output.map(|file| (Event::ErrorOutput, PollFd::new(file, PollFlags::IN))),
        );
        sources.extend(input.map(|file| (Event::Input, PollFd::new(file, PollFlags::OUT))));
        if let Role::Main { input_devices, .. } = &self.role {
            let devices = input_devices.iter().enumerate();
            sources.extend(
                devices.map(|(index, device)| {
                    (Event::Device(index), PollFd::new(device, PollFlags::IN))
                }),
            );
        }
        // The exit is the last event, so that earlier output is processed first.
        sources.push((Event::Ended, PollFd::new(&self.process, PollFlags::IN)));
        let (events, mut files): (Vec<_>, Vec<_>) = sources.into_iter().unzip();
        match poll(&mut files, None) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
        let ready = events.into_iter().zip(files).filter_map(|(event, file)| {
            let what = file.revents();
            if event == Event::Message && what.intersects(GONE) {
                Some(Event::HostGone)
            } else {
                (!what.is_empty()).then_some(event)
            }
        });
        Ok(ready.collect())
    }

    /// Processes the messages that a client has sent before it left. Their size is limited by the
    /// receive buffer of the connection.
    fn receive_rest(&mut self, connection: &File) {
        while let Ok(Received::Message) = self.receive(connection) {}
    }

    /// Processes the next message from the host.
    fn receive(&mut self, mut connection: &File) -> Result<Received, ServiceError> {
        match FromHost::read(&mut connection)? {
            Some(FromHost::Input(bytes)) if bytes.is_empty() => {
                if self.streams.terminal.is_some() {
                    self.waiting.push(END_OF_INPUT);
                }
                self.end_input();
            }
            Some(FromHost::Input(bytes)) => {
                self.waiting.extend(bytes);
                self.feed();
            }
            Some(FromHost::Control(Control::Signal(number))) => self.signal(number)?,
            Some(FromHost::Control(Control::Resize(size))) => self.resize(size)?,
            Some(_) => {
                let message = "unexpected message for a running command";
                return Err(ServiceError::new(Reason::InvalidRequest, message));
            }
            None => return Ok(Received::End),
        }
        Ok(Received::Message)
    }

    /// Writes buffered input to the command, as far as possible without blocking.
    fn feed(&mut self) {
        while let (Some(file), false) = (&mut self.streams.input, self.waiting.is_empty()) {
            match file.write(&self.waiting) {
                Ok(count) => drop(self.waiting.drain(..count)),
                Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                // The command has closed its input. Many commands do not read all of it.
                Err(_) => self.streams.input = None,
            }
        }
        self.waiting.clear();
        if self.input == InputState::Ending {
            self.streams.input = None;
        }
    }

    /// Reads the events of an input device, and requests the end of the command if the power button
    /// was pressed.
    fn read_device(&mut self, index: usize) {
        let Role::Main {
            stop_signal,
            input_devices,
        } = &mut self.role
        else {
            return;
        };
        match input_devices.get(index).map(power_button::is_pressed) {
            Some(Some(true)) => {
                let stop_signal = *stop_signal;
                self.kill(stop_signal);
            }
            Some(Some(false)) | None => {}
            // The other devices keep their order until the next wait.
            Some(None) => drop(input_devices.remove(index)),
        }
    }

    /// Sends a signal by number to the command.
    fn signal(&self, number: u8) -> Result<(), ServiceError> {
        let signal = Signal::from_named_raw(number.into()).ok_or_else(|| {
            ServiceError::new(Reason::InvalidRequest, format!("invalid signal {number}"))
        })?;
        self.kill(signal);
        Ok(())
    }

    /// Sends a signal to the command: to its first process or to all processes, depending on its
    /// role.
    fn kill(&self, signal: Signal) {
        let is_main = matches!(self.role, Role::Main { .. });
        // The process ID is still valid, because the agent has not waited for the process. The
        // process group does not exist yet if the launcher has not created its session.
        if is_main || kill_process_group(self.id, signal).is_err() {
            let _ = kill_process(self.id, signal);
        }
    }

    /// Sends a signal to all process groups in the session of the command, such as the background
    /// jobs of an interactive shell.
    fn kill_all(&self, signal: Signal) {
        self.kill(signal);
        let groups = groups::of_session(self.id).unwrap_or_default();
        for group in groups.into_iter().filter(|group| *group != self.id) {
            // The group may have ended in the meantime.
            let _ = kill_process_group(group, signal);
        }
    }

    /// Transfers the remaining output, and returns the result of the command.
    fn conclude(&mut self, peers: Peers<'_>) -> Result<Ending, ServiceError> {
        for _ in 0..MAX_LAST_MESSAGES {
            let streams = &mut self.streams;
            let output = forward(&mut streams.output, FromGuest::Output, peers)?;
            let stream = &mut streams.error_output;
            let error_output = forward(stream, FromGuest::ErrorOutput, peers)?;
            if (output, error_output) == (Forwarded::Nothing, Forwarded::Nothing) {
                break;
            }
        }
        let status = self.child.wait();
        let status =
            status.map_err(|error| ServiceError::refused("wait for the command", &error))?;
        Ok(ending_of(status))
    }

    /// Terminates all processes of the command, and kills those that remain after `grace`.
    fn end(&mut self, grace: Duration) {
        let begin = Instant::now();
        self.kill_all(Signal::TERM);
        let mut files = [PollFd::new(&self.process, PollFlags::IN)];
        let timeout = Timespec::try_from(grace).ok();
        let _ = poll(&mut files, timeout.as_ref());
        let has_ended = || groups::of_session(self.id).is_some_and(|groups| groups.is_empty());
        while begin.elapsed() < grace && !has_ended() {
            sleep(SEARCH_INTERVAL);
        }
        // The ID of the session is valid until the agent has waited for the first process.
        self.kill_all(Signal::KILL);
        if let Err(error) = self.child.wait() {
            eprintln!("kiln-agent: cannot wait for a command: {error}");
        }
    }
}

/// The result of [`Session::receive`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Received {
    /// The message was processed.
    Message,
    /// The host has closed the connection.
    End,
}

/// The result of [`forward`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Forwarded {
    /// Output was sent.
    Some,
    /// No output is available.
    Nothing,
}

/// Sends the available output of a stream to the receivers, up to the maximum message size. Closes
/// the stream at its end.
fn forward(
    stream: &mut Option<File>,
    message: impl FnOnce(Vec<u8>) -> FromGuest,
    peers: Peers<'_>,
) -> Result<Forwarded, ServiceError> {
    let Some(file) = stream else {
        return Ok(Forwarded::Nothing);
    };
    let mut bytes = vec![0; MAX_CONTENT_SIZE];
    match file.read(&mut bytes) {
        Ok(count) if count > 0 => {
            bytes.truncate(count);
            if let Some(mut console) = peers.console {
                // The command continues without a console too.
                let _ = console.write_all(&bytes);
            }
            if let Some(mut connection) = peers.host {
                message(bytes).write(&mut connection)?;
            }
            Ok(Forwarded::Some)
        }
        Err(error) if [ErrorKind::WouldBlock, ErrorKind::Interrupted].contains(&error.kind()) => {
            Ok(Forwarded::Nothing)
        }
        // A terminal reports an error after all processes have closed it.
        Ok(_) | Err(_) => {
            *stream = None;
            Ok(Forwarded::Nothing)
        }
    }
}

/// Returns whether the host has closed a connection. Unread messages may remain.
fn has_left(connection: &File) -> bool {
    let mut files = [PollFd::new(connection, PollFlags::RDHUP)];
    let polled = poll(&mut files, Some(&Timespec::default()));
    polled.is_ok() && files.iter().any(|file| file.revents().intersects(GONE))
}

/// Returns the error for a closed connection.
fn host_gone() -> ServiceError {
    ProtocolError::Interrupted(ErrorKind::ConnectionAborted.into()).into()
}

/// Converts an exit status to the message for the host.
fn ending_of(status: ExitStatus) -> Ending {
    let number = |number: i32| u8::try_from(number).unwrap_or(u8::MAX);
    match status.signal() {
        Some(signal) => Ending::Signalled(number(signal)),
        None => Ending::Exited(status.code().map_or(u8::MAX, number)),
    }
}

#[cfg(test)]
mod tests;
