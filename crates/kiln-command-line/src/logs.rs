//! `kiln logs`: the output of a VM.

use std::io::{self, ErrorKind, Write};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use clap::Args;
use kiln_error_codes::ErrorCode;
use kiln_spec::{SerialOutput, descriptor_in};

use crate::Error;
use crate::background::BackgroundVm;
use crate::diagnostics::tell;
use crate::failure::Failure;
use crate::log_file::LogFile;

/// The interval between checks for new output.
const INTERVAL: Duration = Duration::from_millis(100);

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
        loop {
            // This check precedes the read, so that the last output before the stop is included.
            let is_last = !self.follow || vm.has_stopped();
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
            thread::sleep(INTERVAL);
        }
    }

    /// Returns the path of the requested log, if it exists.
    fn path(&self, vm: &BackgroundVm) -> Result<Option<PathBuf>, Failure> {
        let directory = vm.directory();
        if self.kiln {
            return Ok(Some(directory.kiln_log()));
        }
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
