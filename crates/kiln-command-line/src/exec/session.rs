//! The connection of a command in a guest to the standard files of this process.

use std::io::{self, ErrorKind, IsTerminal, Read, Write};
use std::ops::ControlFlow::{self, Break, Continue};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

use kiln_sdk::{AgentError, CommandEvent, Control, Ending, RunningCommand};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::retry_on_intr;

use crate::Error;
use crate::failure::{Failure, host_failure};
use crate::session_threads::SessionThreads;
use crate::signals::{EndSignals, SizeChanges, number_of, wait};
use crate::terminal::{self, END_KEY};

/// The maximum size of one message with input.
const READ_SIZE: usize = 16 << 10;

/// The source of a command's input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Input {
    /// No input.
    None,
    /// The standard input of this process.
    Bytes,
    /// A terminal, with a key that ends the session.
    Keys,
}

/// The effect of the end of the input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum OnInputEnd {
    /// The command receives the end of its input.
    Forward,
    /// None. The input of the command stays open for later clients.
    Ignore,
}

/// The side that ended a command.
#[derive(Debug)]
pub(crate) enum End {
    /// The command, or another process in the guest.
    Command(Ending),
    /// The guest agent could not start the command, or the connection failed.
    Failure(AgentError),
    /// The user of this process, with a key or a signal.
    User,
}

/// The effect of a signal that requests the end of this process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum OnSignal {
    /// The session ends.
    End,
    /// The command receives the first signal, and can end in an orderly way. The second one ends
    /// the session.
    Forward,
}

/// A running command.
#[derive(Debug)]
pub(crate) struct Session {
    /// The command.
    command: Arc<RunningCommand>,
    /// The source of its input.
    input: Input,
    /// The effect of the end of this source.
    on_input_end: OnInputEnd,
    /// The signals that request the end of this process.
    end_signals: EndSignals,
    /// The effect of these signals.
    on_signal: OnSignal,
    /// The signals for a new size of the terminal.
    size_changes: SizeChanges,
}

impl Session {
    /// Prepares the session of a command. The threads of the session inherit the blocked
    /// `end_signals`.
    pub(crate) fn new(
        command: RunningCommand,
        input: Input,
        on_input_end: OnInputEnd,
        end_signals: EndSignals,
        on_signal: OnSignal,
    ) -> Result<Self, Failure> {
        let size_changes = SizeChanges::block();
        Ok(Self {
            command: Arc::new(command),
            input,
            on_input_end,
            end_signals,
            on_signal,
            size_changes: size_changes
                .map_err(|error| host_failure("to receive signals", &error))?,
        })
    }

    /// Transfers input and output until one side ends, and closes the connection.
    pub(crate) fn run(self) -> Result<End, Error> {
        let command = Arc::clone(&self.command);
        let end = self.transfer();
        // The thread for the input may wait for the user, and would keep the connection open. The
        // guest waits for its end before it powers off.
        command.close();
        end
    }

    /// Transfers input and output until one side ends.
    fn transfer(self) -> Result<End, Error> {
        let threads = SessionThreads::new();
        let command = Arc::clone(&self.command);
        let (output, errors) = (terminal::output()?, terminal::error_output()?);
        threads.start("output", move || {
            Some(print_output(&command, output, errors))
        })?;
        let command = Arc::clone(&self.command);
        threads.start("input", move || {
            match (send_input(&command, self.input), self.on_input_end) {
                (Ok(Break(())), _) => return Some(Ok(End::User)),
                // The command must not take the input so far for complete.
                (Err(error), OnInputEnd::Forward) => {
                    return Some(Err(host_failure("to read the input", &error).into()));
                }
                (Ok(Continue(())), OnInputEnd::Forward) => {
                    let _ = command.end_input();
                }
                (_, OnInputEnd::Ignore) => {}
            }
            None
        })?;
        // The connection accepts no message while the command does not read its input. The thread
        // for the signals must not wait for it, because the second signal has to end the session.
        let (controls, wanted) = channel();
        let command = Arc::clone(&self.command);
        threads.start("controls", move || {
            // The thread for the output reports the cause of a failure.
            let _ = wanted
                .iter()
                .try_for_each(|control| command.control(control));
            None
        })?;
        threads.start("signals", move || {
            self.follow_signals(&controls);
            Some(Ok(End::User))
        })?;
        threads.wait_for_end()
    }

    /// Passes each new size of the terminal to `controls`, and handles the signals, until one of
    /// them requests the end of the session.
    fn follow_signals(&self, controls: &Sender<Control>) {
        let mut on_signal = self.on_signal;
        loop {
            let mut files = [
                PollFd::new(&self.end_signals, PollFlags::IN),
                PollFd::new(&self.size_changes, PollFlags::IN),
            ];
            if wait(&mut files, None).is_err() {
                return;
            }
            if let Some(signal) = self.end_signals.next() {
                if on_signal == OnSignal::End {
                    return;
                }
                // The receiver only ends with the connection.
                let _ = controls.send(Control::Signal(number_of(signal)));
                on_signal = OnSignal::End;
            }
            if self.size_changes.have_come() {
                // A command without a terminal ignores the size.
                let _ = controls.send(Control::Resize(terminal::size()));
            }
        }
    }
}

/// Prints the output of the command until it ends.
fn print_output(
    command: &RunningCommand,
    mut output: impl Write,
    mut errors: impl Write,
) -> Result<End, Error> {
    loop {
        match command.next_event() {
            Ok(CommandEvent::Output(bytes)) => output.write_all(&bytes)?,
            Ok(CommandEvent::ErrorOutput(bytes)) => errors.write_all(&bytes)?,
            Ok(CommandEvent::Ended(ending)) => return Ok(End::Command(ending)),
            Err(error) => return Ok(End::Failure(error)),
        }
    }
}

/// Sends the input until its end. Breaks if the user has pressed the key that ends the session.
fn send_input(command: &RunningCommand, input: Input) -> io::Result<ControlFlow<()>> {
    if input == Input::None {
        return Ok(Continue(()));
    }
    let mut bytes = vec![0; READ_SIZE];
    let mut source = io::stdin().lock();
    loop {
        let count = match read_input(&mut source, &mut bytes)? {
            0 => return Ok(Continue(())),
            count => count,
        };
        let typed = bytes.get(..count).unwrap_or_default();
        if input == Input::Keys && typed.contains(&END_KEY) {
            return Ok(Break(()));
        }
        // The thread for the output reports the cause of the failure.
        if command.write_input(typed).is_err() {
            return Ok(Continue(()));
        }
    }
}

/// Waits for the next input. Returns 0 at its end.
fn read_input(source: &mut (impl Read + AsFd), bytes: &mut [u8]) -> io::Result<usize> {
    loop {
        match source.read(bytes) {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            // Another program that uses the same file has made it non-blocking.
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                let mut files = [PollFd::new(source, PollFlags::IN)];
                retry_on_intr(|| poll(&mut files, None))?;
            }
            // A process in the background can no longer read from its terminal after the end of its
            // shell.
            Err(_) if source.as_fd().is_terminal() => return Ok(0),
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::net::UnixStream;
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn an_input_that_cannot_be_read_does_not_look_complete() {
        let mut directory = File::open("/").unwrap();
        let error = read_input(&mut directory, &mut [0; 8]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::IsADirectory);
        assert_eq!(
            read_input(&mut File::open("/dev/null").unwrap(), &mut [0; 8]).unwrap(),
            0
        );
    }

    #[test]
    fn a_non_blocking_input_is_read_completely() {
        let (mut source, mut writer) = UnixStream::pair().unwrap();
        source.set_nonblocking(true).unwrap();
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            writer.write_all(b"data").unwrap();
        });
        let mut bytes = [0; 8];
        assert_eq!(read_input(&mut source, &mut bytes).unwrap(), 4);
        writer.join().unwrap();
        assert_eq!(read_input(&mut source, &mut bytes).unwrap(), 0);
    }
}
