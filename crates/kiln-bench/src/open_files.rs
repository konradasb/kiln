//! Limit of open files of the harness and the VMMs that it starts.

use std::io;

/// Raises the limit to the maximum for this process. The harness needs an open file for each
/// process that it waits for, and most systems allow only 1,024 by default.
#[cfg(target_os = "linux")]
pub(crate) fn raise_limit() -> io::Result<()> {
    use rustix::process::{Resource, getrlimit, setrlimit};

    let mut limit = getrlimit(Resource::Nofile);
    limit.current = limit.maximum;
    Ok(setrlimit(Resource::Nofile, limit)?)
}

/// Always fails: the harness runs only on Linux, and compiles on other platforms for its unit
/// tests.
#[cfg(not(target_os = "linux"))]
pub(crate) fn raise_limit() -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}
