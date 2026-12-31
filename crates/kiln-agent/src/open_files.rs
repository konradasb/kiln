//! The limit for the open files of the agent.
//!
//! Each running command requires several descriptors, so the usual soft limit of 1024 is too low
//! for the maximum number of connections. The commands get the original limit back, because
//! programs that use `select` do not support larger descriptors.

use std::io;
use std::sync::OnceLock;

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// The soft limit before [`raise`]. `None` means that there is none.
static ORIGINAL: OnceLock<Option<u64>> = OnceLock::new();

/// Raises the soft limit of this process to its hard limit.
pub(crate) fn raise() {
    let limits = getrlimit(Resource::Nofile);
    ORIGINAL.get_or_init(|| limits.current);
    let raised = Rlimit {
        current: limits.maximum,
        ..limits
    };
    if let Err(error) = setrlimit(Resource::Nofile, raised) {
        eprintln!("kiln-agent: cannot raise the limit for open files: {error}");
    }
}

/// Returns the soft limit for commands, or `None` if there is none.
pub(crate) fn limit_of_commands() -> Option<u64> {
    let original = ORIGINAL.get().copied();
    original.unwrap_or_else(|| getrlimit(Resource::Nofile).current)
}

/// Changes the soft limit of this process to the result of [`limit_of_commands`] in the agent.
pub(crate) fn restore(limit: Option<u64>) -> io::Result<()> {
    let limits = getrlimit(Resource::Nofile);
    Ok(setrlimit(
        Resource::Nofile,
        Rlimit {
            current: limit,
            ..limits
        },
    )?)
}
