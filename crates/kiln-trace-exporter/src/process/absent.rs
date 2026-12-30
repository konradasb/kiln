//! The absence of the exporter. It must be a fork in a confined process, which requires Linux.

use std::io::{self, ErrorKind};

use crate::settings::{ExporterSettings, LogOutput};

/// Fails, because the exporter requires Linux.
///
/// # Errors
///
/// Always.
///
/// # Safety
///
/// The function has no requirements, unlike that of Linux.
pub unsafe fn start(_settings: &ExporterSettings, _log_output: LogOutput) -> io::Result<()> {
    let detail = "the export of traces requires Linux";
    Err(io::Error::new(ErrorKind::Unsupported, detail))
}
