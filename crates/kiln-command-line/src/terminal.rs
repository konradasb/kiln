//! The terminal of Kiln's user as the console of a guest.

use std::fs::File;
use std::io::{self, IsTerminal};
use std::os::fd::AsFd;

use kiln_sdk::TerminalSize;
use rustix::termios::{
    InputModes, LocalModes, OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr,
};

use crate::diagnostics::tell;
use crate::failure::{Failure, host_failure};

/// The byte that a terminal sends for Ctrl-].
pub(crate) const END_KEY: u8 = 0x1d;

/// The size for a terminal of unknown size.
const USUAL_SIZE: TerminalSize = TerminalSize {
    rows: 24,
    columns: 80,
};

/// Standard input and output, configured for a guest.
///
/// If the input is a terminal, it is in raw mode: every key goes to the guest immediately,
/// including Ctrl-C. The previous mode is restored on drop.
#[derive(Debug)]
pub(crate) struct Terminal {
    /// The modes, if standard input is a terminal.
    modes: Option<Modes>,
}

/// The modes of a terminal. The filter for system calls permits a change of the mode, but no read.
#[derive(Debug)]
struct Modes {
    /// The previous mode.
    before: Termios,
    /// The raw mode.
    raw: Termios,
}

impl Terminal {
    /// Configures standard input for a guest. If it is a terminal, `notice` is printed first.
    pub(crate) fn open(notice: Option<&str>) -> Result<Self, Failure> {
        let input = io::stdin();
        if !input.is_terminal() {
            return Ok(Self { modes: None });
        }
        let prepare = || {
            let before = tcgetattr(&input)?;
            let mut raw = before.clone();
            // The guest handles echo, line editing and Ctrl-C itself. The output flags stay the
            // same, because Kiln's own messages depend on them.
            raw.local_modes -=
                LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG | LocalModes::IEXTEN;
            raw.input_modes -= InputModes::ICRNL | InputModes::IXON;
            tcsetattr(&input, OptionalActions::Now, &raw)?;
            Ok(Modes { before, raw })
        };
        let modes =
            prepare().map_err(|error: io::Error| host_failure("to use the terminal", &error))?;
        if let Some(notice) = notice {
            tell(format_args!("{notice}"));
        }
        Ok(Self { modes: Some(modes) })
    }

    /// Restores the previous mode while no guest runs.
    pub(crate) fn release(&self) {
        self.set_mode(|modes| &modes.before);
    }

    /// Sets the raw mode again for a guest, and prints `notice` if standard input is a terminal.
    pub(crate) fn use_again(&self, notice: &str) {
        self.set_mode(|modes| &modes.raw);
        if self.modes.is_some() {
            tell(format_args!("{notice}"));
        }
    }

    /// Sets one of the modes. This fails if the terminal has been closed, and has no use then.
    fn set_mode(&self, select: impl FnOnce(&Modes) -> &Termios) {
        if let Some(modes) = &self.modes {
            let _ = tcsetattr(io::stdin(), OptionalActions::Now, select(modes));
        }
    }

    /// Returns the byte that ends the session. It has no special meaning in a pipe or a file.
    pub(crate) fn end_key(&self) -> Option<u8> {
        self.modes.as_ref().map(|_| END_KEY)
    }
}

/// Returns standard input as a separate file.
pub(crate) fn input() -> Result<File, Failure> {
    duplicate(io::stdin())
}

/// Returns standard output as a separate file, which has no buffer and no lock.
pub(crate) fn output() -> Result<File, Failure> {
    duplicate(io::stdout())
}

/// Returns standard error as a separate file, which has no lock.
pub(crate) fn error_output() -> Result<File, Failure> {
    duplicate(io::stderr())
}

/// Duplicates a descriptor.
pub(crate) fn duplicate(file: impl AsFd) -> Result<File, Failure> {
    let file = file.as_fd().try_clone_to_owned();
    file.map(File::from)
        .map_err(|error| host_failure("to use the terminal", &error))
}

/// Returns the size of the terminal at standard output, or a default without a terminal.
pub(crate) fn size() -> TerminalSize {
    let size = tcgetwinsize(io::stdout()).ok();
    let size = size.filter(|size| size.ws_row > 0 && size.ws_col > 0);
    size.map_or(USUAL_SIZE, |size| TerminalSize {
        rows: size.ws_row,
        columns: size.ws_col,
    })
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.release();
    }
}
