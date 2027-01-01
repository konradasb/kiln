//! `kiln logs`: the output of a VM.

use std::io::{self, ErrorKind, Write};
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

use clap::Args;
use kiln_error_codes::ErrorCode;
use kiln_spec::{SerialOutput, descriptor_in};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::Error;
use crate::background::BackgroundVm;
use crate::diagnostics::tell;
use crate::events::is_last;
use crate::failure::Failure;
use crate::log_file::LogFile;
use crate::session_threads::start_thread;
use crate::terminal_text::EscapedOutput;
use crate::vm_at_socket;

/// The interval between checks for new output. A check is one system call on the log file, and
/// sends no request to the process of the VM.
const INTERVAL: Duration = Duration::from_millis(100);

/// The wait before the next attempt to follow the events of a VM that still runs.
const RECONNECT_INTERVAL: Duration = Duration::from_millis(100);

/// The arguments of `kiln logs`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln logs web
  kiln logs --follow web
  kiln logs --kiln web      # Kiln's own messages, such as the cause of a failure

The guest's output is printed unfiltered, including terminal escape sequences.")]
pub(crate) struct Logs {
    /// Name of the VM, or a unique prefix of it.
    #[arg(value_name = "VM")]
    name: String,
    /// Follow the log until the VM stops.
    #[arg(short, long)]
    follow: bool,
    /// Print Kiln's messages instead of the guest's output.
    #[arg(long)]
    kiln: bool,
}

impl Logs {
    /// Prints the log.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        vm_at_socket::refuse(
            &self.name,
            "read the standard error of the process for the messages of Kiln, such as with `journalctl \
             --unit kiln@NAME` for a service, and the file in `serial.path` for the console",
        )?;
        let vm = BackgroundVm::named(&self.name)?;
        let Some(path) = self.path(&vm)? else {
            let name = vm.directory().name();
            tell(format_args!("the console of `{name}` has no log file"));
            return Ok(());
        };
        let mut file = match LogFile::open(&path) {
            Ok(file) => file,
            Err(error) => {
                let detail = format!("cannot read {}: {error}", path.display());
                return Err(not_readable(&vm, &error, detail).into());
            }
        };
        // The process of the VM writes its messages, but the user expects those of Kiln.
        let mut escaped;
        let output: &mut dyn Write = if self.kiln {
            escaped = EscapedOutput::new(output);
            &mut escaped
        } else {
            output
        };
        let stop = self.follow.then(|| notice_stop(vm)).transpose()?;
        let mut is_last = stop.is_none();
        loop {
            let gone = file.print_more(output)?;
            output.flush()?;
            if gone > 0 {
                tell(format_args!(
                    "{gone} bytes of old output were discarded, see `serial.keep` in the spec"
                ));
            }
            if is_last {
                return Ok(());
            }
            if has_no_reader(io::stdout()) {
                return Ok(());
            }
            // The next read follows the stop, so it includes the last output.
            is_last = stop.as_ref().is_none_or(has_stopped_after_wait);
        }
    }

    /// Returns the path of the requested log, if it exists.
    fn path(&self, vm: &BackgroundVm) -> Result<Option<PathBuf>, Failure> {
        let directory = vm.directory();
        if self.kiln {
            return Ok(Some(directory.kiln_log()));
        }
        vm.check_that_it_has_arrived()?;
        let serial = directory.read_vm()?.spec.serial;
        Ok(match serial.output {
            SerialOutput::Terminal => Some(directory.console_log()),
            SerialOutput::File => {
                let path = serial.path.as_deref();
                if path.and_then(descriptor_in).is_some() {
                    return Err(no_path(directory.name()));
                }
                serial.path
            }
            SerialOutput::Fifo | SerialOutput::None => None,
        })
    }
}

/// Returns a channel that is closed as soon as the VM has stopped.
fn notice_stop(vm: BackgroundVm) -> Result<Receiver<()>, Failure> {
    let (running, stop) = channel();
    start_thread("events", move || {
        wait_for_stop(&vm);
        drop(running);
    })?;
    Ok(stop)
}

/// Waits until the VM has stopped, or no longer exists.
///
/// The events end without a stop if the process of the VM was killed. The state of the VM is then
/// `stopped`. If the VM still runs, only the connection was lost.
fn wait_for_stop(vm: &BackgroundVm) {
    while !vm.has_stopped() {
        if let Ok(events) = vm.client().events(None) {
            let mut changes = events.map_while(Result::ok).map(|event| event.change);
            if changes.any(|change| is_last(&change, || vm.current_state())) {
                // The VM may still run if it has not responded.
                continue;
            }
        }
        thread::sleep(RECONNECT_INTERVAL);
    }
}

/// Waits for the next check of the log. Returns early if the VM stops, and then returns true.
fn has_stopped_after_wait(stop: &Receiver<()>) -> bool {
    stop.recv_timeout(INTERVAL) == Err(RecvTimeoutError::Disconnected)
}

/// Returns whether nobody can read the standard output any more. Without this check, the command
/// would continue until the next output of the guest, for example after the end of an SSH session.
fn has_no_reader(output: impl AsFd) -> bool {
    // Linux reports the end without being asked, but macOS only to a program that wants to write.
    let mut files = [PollFd::new(&output, PollFlags::OUT)];
    let end = PollFlags::HUP | PollFlags::ERR;
    poll(&mut files, Some(&Timespec::default())).is_ok() && files[0].revents().intersects(end)
}

/// Returns the error for a console log that was passed as a file descriptor.
fn no_path(name: &str) -> Failure {
    Failure {
        code: ErrorCode::ConsoleNotOpened,
        detail: format!("the console log of `{name}` was passed as a file descriptor"),
        fix: Some("read the file by its path".to_owned()),
    }
}

/// Returns the error for an unreadable log.
fn not_readable(vm: &BackgroundVm, error: &io::Error, detail: String) -> Failure {
    let name = vm.directory().name();
    if error.kind() == ErrorKind::NotFound {
        return Failure {
            code: ErrorCode::ConsoleNotOpened,
            detail: format!("`{name}` has no log"),
            fix: Some("the output of `kiln run` is on the terminal of that command".to_owned()),
        };
    }
    Failure {
        code: ErrorCode::ConsoleNotOpened,
        detail,
        fix: None,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn an_output_without_a_reader_is_noticed() {
        let (reader, writer) = io::pipe().unwrap();
        assert!(!has_no_reader(&writer));
        drop(reader);
        assert!(has_no_reader(&writer));
        let (reader, writer) = UnixStream::pair().unwrap();
        assert!(!has_no_reader(&writer));
        drop(reader);
        assert!(has_no_reader(&writer));
    }
}
