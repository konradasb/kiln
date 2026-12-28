//! `kiln console`: the console of a background VM on the terminal.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;

use clap::Args;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

use crate::Error;
use crate::diagnostics::tell;
use crate::failure::{Failure, host_failure};
use crate::named_vm::NamedVm;
use crate::signals::EndSignals;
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
    /// Name of the VM, a unique prefix of it, or the URL of a remote VM.
    #[arg(value_name = "VM")]
    name: String,
}

impl Console {
    /// Connects the terminal to the VM until one side ends.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        let name = vm.label();
        let stream = vm.client().console()?;
        // The terminal must be restored even if a signal ends this process.
        let signals =
            EndSignals::block().map_err(|error| host_failure("to receive signals", &error))?;
        let notice = format!("connected to the console of `{name}`; press Ctrl-] to detach");
        let terminal = Terminal::open(Some(&notice))?;
        let end = Session::new(stream, &terminal)?.run(&signals, output)?;
        drop(terminal);
        match end {
            End::Guest => tell(format_args!("`{name}` has stopped")),
            End::User => tell(format_args!("detached from the console of `{name}`")),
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
    /// The input of the user, or `None` after its end.
    input: Option<File>,
    /// The byte in the input that ends the session.
    end_key: Option<u8>,
    /// Input that the console has not accepted yet.
    waiting: Vec<u8>,
}

impl Session {
    /// Returns a session for the two sides.
    fn new(stream: UnixStream, terminal: &Terminal) -> Result<Self, Failure> {
        let result = stream.set_nonblocking(true);
        result.map_err(|error| host_failure("to use the console", &error))?;
        Ok(Self {
            stream,
            input: Some(terminal::input()?),
            end_key: terminal.end_key(),
            waiting: Vec::new(),
        })
    }

    /// Transfers data until one side ends.
    fn run(mut self, signals: &EndSignals, output: &mut dyn Write) -> Result<End, Error> {
        loop {
            let ready = self.wait(signals)?;
            if ready.is_signalled {
                return Ok(End::User);
            }
            if ready.has_input && self.read_input()? == Input::EndKey {
                return Ok(End::User);
            }
            // A stopped VM accepts no input, but its remaining output is still available. The end
            // of the output ends the session.
            self.send();
            if !self.print(output)? {
                return Ok(End::Guest);
            }
        }
    }

    /// Waits for an event.
    fn wait(&self, signals: &EndSignals) -> Result<Ready, Failure> {
        let mut awaited = PollFlags::IN;
        if !self.waiting.is_empty() {
            awaited |= PollFlags::OUT;
        }
        let mut files = vec![
            PollFd::new(signals, PollFlags::IN),
            PollFd::new(&self.stream, awaited),
        ];
        let has_room = self.waiting.len() < INPUT_CAPACITY;
        let input = self.input.as_ref().filter(|_| has_room);
        files.extend(input.map(|file| PollFd::new(file, PollFlags::IN)));
        match poll(&mut files, None) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(host_failure("to wait", &error.into())),
        }
        let is_ready = |index: usize| {
            files
                .get(index)
                .is_some_and(|file| !file.revents().is_empty())
        };
        Ok(Ready {
            is_signalled: is_ready(0),
            has_input: is_ready(2),
        })
    }

    /// Reads the input of the user.
    fn read_input(&mut self) -> Result<Input, Failure> {
        let Some(file) = &mut self.input else {
            return Ok(Input::Text);
        };
        let mut bytes = [0; READ_SIZE];
        let count = file.read(&mut bytes);
        let count = count.map_err(|error| host_failure("to use the terminal", &error))?;
        if count == 0 {
            // The guest may still send output in response to this input.
            self.input = None;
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

    /// Prints the available output of the guest, up to the size of one read. Returns false at the
    /// end of the output.
    ///
    /// A guest can write faster than the terminal prints. The caller therefore checks for signals
    /// and input before it prints more.
    fn print(&mut self, output: &mut dyn Write) -> Result<bool, Error> {
        let mut bytes = [0; READ_SIZE];
        match self.stream.read(&mut bytes) {
            Ok(0) => Ok(false),
            Ok(count) => {
                output.write_all(bytes.get(..count).unwrap_or_default())?;
                output.flush()?;
                Ok(true)
            }
            Err(error) => Ok(matches!(
                error.kind(),
                ErrorKind::WouldBlock | ErrorKind::Interrupted
            )),
        }
    }

    /// Sends as much input as the console accepts now. Discards the input if the console is closed.
    fn send(&mut self) {
        while !self.waiting.is_empty() {
            match self.stream.write(&self.waiting) {
                Ok(count) => drop(self.waiting.drain(..count)),
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => self.waiting.clear(),
            }
        }
    }
}

/// The events after a wait.
struct Ready {
    /// A signal requests the end of this process.
    is_signalled: bool,
    /// Input is available.
    has_input: bool,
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
