//! Kiln's own log, on standard error.
//!
//! A guest can cause warnings, for example by repeated violations of a device protocol. Each place
//! in the code can therefore print only a limited number of them ([`call_sites`]), so that a guest
//! can neither fill the disk of the host nor hide other warnings.

mod call_sites;
mod destination;
mod entry;

use std::fmt;
use std::io::{self, Write};
use std::sync::mpsc::channel;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use clap::ValueEnum;
use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::failure::Failure;
use crate::session_threads::start_thread;
use crate::terminal;
use call_sites::{CallSite, CallSites, Suppressed};
use destination::Destination;
use entry::Entry;
pub(crate) use entry::message_of_line;

/// The maximum length of a message, in bytes. A message can contain text of the guest.
const MAX_MESSAGE_LENGTH: usize = 2048;

/// The target of messages that no module logs, such as the failure of a command.
const TARGET: &str = "kiln";

/// The time limit for a notice at the end of a session.
const NOTICE_TIMEOUT: Duration = Duration::from_millis(500);

/// The format of the log.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum LogFormat {
    /// Lines for people.
    Text,
    /// One JSON object per line.
    Json,
}

impl LogFormat {
    /// Returns the value of the option.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
        }
    }
}

/// What a line in the text format names as its subject. The JSON format always contains the VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TextSubject {
    /// Nothing: the user has started this process in a terminal, and knows the VM.
    Process,
    /// The VM: the log can be in a journal together with those of other VMs.
    Vm,
}

/// The logger of this process.
static LOGGER: StandardError = StandardError(Mutex::new(State {
    format: LogFormat::Text,
    destination: Destination::Unlimited,
    vm: None,
    text_subject: TextSubject::Process,
    call_sites: CallSites::new(),
}));

/// A logger that writes one line per message to standard error.
///
/// Every function locks standard error before the state. A fork holds the lock of standard error
/// (`kiln_fork::fork`), so no other thread can hold the lock of the state at that time, which would
/// never be released in the child.
#[derive(Debug)]
struct StandardError(Mutex<State>);

/// The state of the logger.
#[derive(Debug)]
struct State {
    /// The format.
    format: LogFormat,
    /// How messages are written.
    destination: Destination,
    /// The name of the VM in this process, if there is one.
    vm: Option<String>,
    /// What a line in the text format names.
    text_subject: TextSubject,
    /// The numbers of messages from each place in the code.
    call_sites: CallSites,
}

impl StandardError {
    /// Returns the state. The caller must hold the lock of standard error.
    fn state(&self, _: &io::StderrLock<'_>) -> MutexGuard<'_, State> {
        // No thread panics while it holds the lock.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    /// Writes a message as one line, or several lines if it is a text for people.
    ///
    /// Unlike `eprintln!`, this does not panic on failure. The terminal may have been closed, and
    /// the VM must still shut down.
    fn write(&mut self, output: &mut io::StderrLock<'_>, entry: &Entry<'_>) {
        let line = self.line(entry);
        self.destination.write(output, line.as_bytes());
    }

    /// Returns a message in the format of the log, with the end of the line.
    fn line(&self, entry: &Entry<'_>) -> String {
        let mut line = match self.format {
            LogFormat::Text => {
                let is_named = self.text_subject == TextSubject::Vm;
                entry.to_text(self.vm.as_deref().filter(|_| is_named))
            }
            LogFormat::Json => entry.to_json(self.vm.as_deref()),
        };
        line.push('\n');
        line
    }

    /// Writes how many messages were suppressed.
    fn write_suppressed(&mut self, output: &mut io::StderrLock<'_>, suppressed: Suppressed) {
        self.write(output, &Entry::suppressed(suppressed));
    }
}

impl Log for StandardError {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        // The level from `start` is the only filter.
        true
    }

    fn log(&self, record: &Record<'_>) {
        let mut output = io::stderr().lock();
        let mut state = self.state(&output);
        // The limit does not apply to levels below warnings, which the user has enabled explicitly.
        if record.level() <= Level::Warn {
            let now = Instant::now();
            for suppressed in state.call_sites.take_due(now) {
                state.write_suppressed(&mut output, suppressed);
            }
            if !state.call_sites.admit(&CallSite::of(record), record, now) {
                return;
            }
        }
        state.write(&mut output, &Entry::of_record(record));
    }

    /// Writes how many messages were suppressed since the last ones.
    fn flush(&self) {
        let mut output = io::stderr().lock();
        let mut state = self.state(&output);
        for suppressed in state.call_sites.take_all() {
            state.write_suppressed(&mut output, suppressed);
        }
    }
}

/// Enables log messages of this level and above.
pub(crate) fn start(level: LevelFilter, format: LogFormat) {
    LOGGER.state(&io::stderr().lock()).format = format;
    // This fails only if the logger is already installed.
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(level);
    }
}

/// Limits the time for the reader of standard error to accept a message from now on. The process of
/// a VM calls this at its start, and again after a change of standard error.
pub(crate) fn limit_waits() {
    let output = io::stderr().lock();
    LOGGER.state(&output).destination = Destination::limited(&output);
}

/// Returns the format of the log.
pub(crate) fn format() -> LogFormat {
    LOGGER.state(&io::stderr().lock()).format
}

/// Sets the name of the VM that all further messages contain: those in JSON, and those in the text
/// format after a call of [`name_vm_in_text`].
pub(crate) fn set_vm(name: &str) {
    LOGGER.state(&io::stderr().lock()).vm = Some(name.to_owned());
}

/// Removes the name of the VM. A forked process calls this, because its VM has another name.
pub(crate) fn forget_vm() {
    LOGGER.state(&io::stderr().lock()).vm = None;
}

/// Adds the name of the VM to all further messages in the text format.
pub(crate) fn name_vm_in_text() {
    LOGGER.state(&io::stderr().lock()).text_subject = TextSubject::Vm;
}

/// Writes a notice for the user, whatever the level of the log.
pub(crate) fn tell(message: fmt::Arguments<'_>) {
    write(&Entry::notice(message));
}

/// Writes a notice like [`tell`] at the end of a session with a guest. A terminal that accepts no
/// output cannot prevent the end of this process: the notice is lost after a time limit.
pub(crate) fn tell_in_time(message: fmt::Arguments<'_>) {
    let line = {
        let output = io::stderr().lock();
        LOGGER.state(&output).line(&Entry::notice(message))
    };
    let Ok(mut output) = terminal::error_output() else {
        return;
    };
    let (done, is_done) = channel::<()>();
    let write = move || {
        let _ = output.write_all(line.as_bytes());
        drop(done);
    };
    if start_thread("notice", write).is_ok() {
        // The end of the thread closes the channel.
        let _ = is_done.recv_timeout(NOTICE_TIMEOUT);
    }
}

/// Writes the failure of a command or of the process of a VM, whatever the level of the log.
pub(crate) fn report(failure: &Failure) {
    write(&Entry::failure(failure));
}

/// Writes a message without a limit.
fn write(entry: &Entry<'_>) {
    let mut output = io::stderr().lock();
    let mut state = LOGGER.state(&output);
    state.write(&mut output, entry);
}
