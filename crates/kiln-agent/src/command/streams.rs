//! The input and output of a command: three pipes, or a single terminal.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::process::{self, Stdio};

use kiln_agent_protocol::TerminalSize;
use rustix::io::ioctl_fionbio;
use rustix::pty::{OpenptFlags, grantpt, ioctl_tiocgptpeer, openpt, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};

/// The ends that belong to the agent, all in non-blocking mode.
#[derive(Debug)]
pub(crate) struct Streams {
    /// Standard input, or `None` after its end.
    pub(crate) input: Option<File>,
    /// Standard output, or `None` after its end.
    pub(crate) output: Option<File>,
    /// Standard error, or `None` after its end or with a terminal.
    pub(crate) error_output: Option<File>,
    /// The terminal, if the command has one.
    pub(crate) terminal: Option<File>,
}

impl Streams {
    /// Creates the streams for a new process.
    pub(crate) fn new(
        process: &mut process::Command,
        terminal: Option<TerminalSize>,
    ) -> io::Result<Self> {
        match terminal {
            Some(size) => Self::terminal(process, size),
            None => Self::pipes(process),
        }
    }

    /// Creates three pipes.
    fn pipes(process: &mut process::Command) -> io::Result<Self> {
        let (input, to_input) = io::pipe()?;
        let (from_output, output) = io::pipe()?;
        let (from_error, error) = io::pipe()?;
        process.stdin(input).stdout(output).stderr(error);
        Ok(Self {
            input: Some(non_blocking(to_input.into())?),
            output: Some(non_blocking(from_output.into())?),
            error_output: Some(non_blocking(from_error.into())?),
            terminal: None,
        })
    }

    /// Creates a pseudoterminal.
    fn terminal(process: &mut process::Command, size: TerminalSize) -> io::Result<Self> {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
        let ours = openpt(flags)?;
        grantpt(&ours)?;
        unlockpt(&ours)?;
        // Opening the terminal by its path would be wrong if `/dev/pts` belongs to a container.
        let theirs = ioctl_tiocgptpeer(&ours, flags)?;
        let ours = non_blocking(ours)?;
        resize(&ours, size)?;
        process
            .stdin(Stdio::from(theirs.try_clone()?))
            .stdout(Stdio::from(theirs.try_clone()?))
            .stderr(Stdio::from(theirs));
        Ok(Self {
            input: Some(ours.try_clone()?),
            output: Some(ours.try_clone()?),
            error_output: None,
            terminal: Some(ours),
        })
    }
}

/// Changes the size of a terminal. The kernel then sends `SIGWINCH` to its programs.
pub(crate) fn resize(terminal: &File, size: TerminalSize) -> io::Result<()> {
    let size = Winsize {
        ws_row: size.rows,
        ws_col: size.columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    Ok(tcsetwinsize(terminal, size)?)
}

/// Sets a file to non-blocking mode.
fn non_blocking(file: OwnedFd) -> io::Result<File> {
    ioctl_fionbio(&file, true)?;
    Ok(File::from(file))
}
