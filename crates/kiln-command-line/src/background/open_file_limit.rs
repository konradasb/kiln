//! The limit of open files of a command.

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// Raises the limit of open files of this process to the maximum that the host permits. Most
/// distributions allow only 1,024 at first, because programs that use `select` support no more. A
/// fork needs several open files for each child until the child has started.
pub(super) fn raise_open_file_limit() {
    let maximum = getrlimit(Resource::Nofile).maximum;
    let limit = Rlimit {
        current: maximum,
        maximum,
    };
    if let Err(error) = setrlimit(Resource::Nofile, limit) {
        // The initial limit is sufficient for some hundred children.
        log::debug!("cannot raise the limit of open files: {error}");
    }
}
