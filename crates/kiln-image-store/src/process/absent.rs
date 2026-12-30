//! The absence of confined processes for untrusted images.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::RawFd;
use std::time::Duration;

use kiln_units::ByteSize;

use crate::error::StoreError;

/// The maximum CPU time of a process, of which this system has none.
pub(crate) const CPU_TIME: Duration = Duration::ZERO;

/// The maximum memory of a process, of which this system has none.
pub(crate) const MEMORY: ByteSize = ByteSize::from_bytes(0);

/// The kind of work in a confined process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Task {
    /// The process uses only open files.
    Conversion,
    /// The process also connects to servers.
    Download,
}

/// Checks that this system can convert images.
///
/// # Errors
///
/// Always fails, because images require Linux.
pub fn require_support() -> Result<(), StoreError> {
    Err(StoreError::Process(missing()))
}

/// Fails, because this system has no files that exist only in memory.
///
/// # Errors
///
/// Always.
pub(crate) fn file_in_memory() -> io::Result<File> {
    Err(missing())
}

/// Fails, because this system cannot confine the process.
///
/// # Errors
///
/// Always.
pub(crate) fn run_confined(
    _task: Task,
    _kept: &[RawFd],
    _work: impl FnOnce() -> Result<(), StoreError>,
    _is_wanted: &dyn Fn() -> bool,
) -> Result<(), StoreError> {
    Err(StoreError::Process(missing()))
}

/// Returns the error for a missing facility.
fn missing() -> io::Error {
    io::Error::new(ErrorKind::Unsupported, "container images require Linux")
}
