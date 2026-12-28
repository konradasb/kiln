//! `kiln console`: the console of a background VM on the terminal.

use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;

use clap::Args;
use rustix::event::{PollFd, PollFlags};

use crate::Error;
use crate::diagnostics::tell_in_time;
use crate::failure::{Failure, host_failure};
use crate::named_vm::NamedVm;
use crate::session_threads::SessionThreads;
use crate::signals::{EndSignals, wait};
use crate::terminal::{self, Terminal};

/// The maximum size of buffered input while the guest does not accept any.
const INPUT_CAPACITY: usize = 64 << 10;

/// The size of a single read.
const READ_SIZE: usize = 16 << 10;

/// The arguments of `kiln console`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln console web

The console shows new output only. `kiln logs web` prints earlier output. Press Enter if the screen
stays empty. Ctrl-] detaches from the console, and the VM keeps running.")]
pub(crate) struct Console {
    /// Name of the VM, a unique prefix of it, HOST/VM, or the URL of a remote VM.
    #[arg(value_name = "VM")]
    name: String,
}

impl Console {
    /// Connects the terminal to the VM until one side ends.
    pub(crate) fn run(&self) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        let name = vm.label();
        let stream = vm.client().console()?;
        // The terminal must be restored even if a signal ends this process.
        let signals =
            EndSignals::block().map_err(|error| host_failure("to receive signals", &error))?;
        let notice = format!("connected to the console of `{name}`; press Ctrl-] to detach");
        let terminal = Terminal::open(Some(&notice))?;
        let end = Session::new(stream, &terminal)?.run(signals, terminal::output()?)?;
        drop(terminal);
        match end {
            End::Guest => tell_in_time(format_args!("`{name}` has stopped")),
            End::User => tell_in_time(format_args!("detached from the console of `{name}`")),
        }
        Ok(())
    }
}

/// The side that ended a session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum End {
    /// The VM has ended.
    Guest,
    /// The user has pressed the key, or a signal has arrived.
    User,
}

/// The connection of a terminal and a console.
struct Session {
    /// The console.
    stream: UnixStream,
    /// The input for the console.
    input: ConsoleInput,
}

impl Session {
    /// Returns a session for the two sides.
    fn new(stream: UnixStream, terminal: &Terminal) -> Result<Self, Failure> {
        let input = ConsoleInput {
            console: stream.try_clone().map_err(|error| not_usable(&error))?,
            source: Some(terminal::input()?),
            end_key: terminal.end_key(),
            waiting: Vec::new(),
        };
        // This applies to both descriptors.
        let result = stream.set_nonblocking(true);
        result.map_err(|error| not_usable(&error))?;
        Ok(Self { stream, input })
    }

    /// Transfers data until one side ends. The threads inherit the blocked `signals`.
    fn run(self, signals: EndSignals, output: impl Write + Send + 'static) -> Result<End, Error> {
        let Self { stream, input } = self;
        let threads = SessionThreads::new();
        threads.start("output", move || Some(print_output(&stream, output)))?;
        threads.start("input", move || input.send_all().transpose())?;
        threads.start("signals", move || Some(wait_for_signal(&signals)))?;
        threads.wait_for_end()
    }
}

/// Prints the output of the guest until its end. A stopped VM accepts no input, but its remaining
/// output is still printed.
fn print_output(mut stream: &UnixStream, mut output: impl Write) -> Result<End, Error> {
    let mut bytes = vec![0; READ_SIZE];
    loop {
        wait(&mut [PollFd::new(stream, PollFlags::IN)], None)?;
        match stream.read(&mut bytes) {
            Ok(0) => return Ok(End::Guest),
            Ok(count) => {
                output.write_all(bytes.get(..count).unwrap_or_default())?;
                output.flush()?;
            }
            Err(error) if is_temporary(&error) => {}
            Err(_) => return Ok(End::Guest),
        }
    }
}

/// Waits for a signal that requests the end of this process.
fn wait_for_signal(signals: &EndSignals) -> Result<End, Error> {
    while signals.next().is_none() {
        wait(&mut [PollFd::new(signals, PollFlags::IN)], None)?;
    }
    Ok(End::User)
}

/// The input of the user for a console.
struct ConsoleInput {
    /// The console.
    console: UnixStream,
    /// The input of the user, or `None` after its end.
    source: Option<File>,
    /// The byte in the input that ends the session.
    end_key: Option<u8>,
    /// Input that the console has not accepted yet.
    waiting: Vec<u8>,
}

impl ConsoleInput {
    /// Sends the input to the console. Returns `None` after its end, because the guest may still
    /// send output in response.
    fn send_all(mut self) -> Result<Option<End>, Error> {
        while self.source.is_some() || !self.waiting.is_empty() {
            if self.wait_for_input()? && self.read()? == Input::EndKey {
                return Ok(Some(End::User));
            }
            self.send();
        }
        Ok(None)
    }

    /// Waits for new input, or until the console accepts more of the waiting input. Returns whether
    /// there is new input.
    fn wait_for_input(&self) -> Result<bool, Failure> {
        let has_room = self.waiting.len() < INPUT_CAPACITY;
        let source = self.source.as_ref().filter(|_| has_room);
        let console = (!self.waiting.is_empty()).then_some(&self.console);
        let mut files: Vec<_> = source
            .map(|file| PollFd::new(file, PollFlags::IN))
            .into_iter()
            .chain(console.map(|stream| PollFd::new(stream, PollFlags::OUT)))
            .collect();
        wait(&mut files, None)?;
        let first = files.first().filter(|_| source.is_some());
        Ok(first.is_some_and(|file| !file.revents().is_empty()))
    }

    /// Reads the input of the user.
    fn read(&mut self) -> Result<Input, Failure> {
        let Some(file) = &mut self.source else {
            return Ok(Input::Text);
        };
        let mut bytes = [0; READ_SIZE];
        let count = file.read(&mut bytes);
        let count = count.map_err(|error| host_failure("to use the terminal", &error))?;
        if count == 0 {
            self.source = None;
        }
        let typed = bytes.get(..count).unwrap_or_default();
        self.waiting.extend_from_slice(typed);
        let is_end = |byte| Some(byte) == self.end_key;
        Ok(if typed.iter().copied().any(is_end) {
            Input::EndKey
        } else {
            Input::Text
        })
    }

    /// Sends as much input as the console accepts now. Discards the input if the console is closed.
    fn send(&mut self) {
        while !self.waiting.is_empty() {
            match self.console.write(&self.waiting) {
                Ok(count) => drop(self.waiting.drain(..count)),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if is_temporary(&error) => break,
                Err(_) => self.waiting.clear(),
            }
        }
    }
}

/// Returns whether an operation on a stream can succeed later.
fn is_temporary(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}

/// Returns the failure for a console that cannot be used.
fn not_usable(error: &io::Error) -> Failure {
    host_failure("to use the console", error)
}

/// The input of the user.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Input {
    /// Data for the guest.
    Text,
    /// The key that ends the session.
    EndKey,
}

#[cfg(test)]
mod tests;
