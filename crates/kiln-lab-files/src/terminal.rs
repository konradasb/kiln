//! Terminals for the programs under test.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;

use rustix::fs::{Mode, OFlags, open};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

/// Opens a new terminal. Returns the controlling side, on which a test types and reads like a
/// person, and the side for programs.
///
/// # Errors
///
/// Fails if the host provides no terminal.
pub fn open_terminal() -> io::Result<(File, OwnedFd)> {
    let person = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&person)?;
    unlockpt(&person)?;
    let name = ptsname(&person, Vec::new())?;
    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
    let programs = open(name, flags, Mode::empty())?;
    Ok((person.into(), programs))
}
