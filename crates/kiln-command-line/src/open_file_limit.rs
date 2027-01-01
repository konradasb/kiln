//! The limit of open files of a process.

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// Raises the limit of open files of this process to the maximum that the host permits. Most
/// distributions allow only 1,024 at first, because programs that use `select` support no more.
///
/// The process of a VM needs an open file for each vsock connection and for each client, and the
/// gateway of `kiln expose` needs two for each client. A fork needs several for each child until
/// the child has started. The conversion of an image needs up to two for each layer. Child
/// processes inherit the limit, and all of them are parts of Kiln. The seccomp filters do not
/// permit the change, so it must precede the confinement.
pub(crate) fn raise_open_file_limit() {
    let maximum = getrlimit(Resource::Nofile).maximum;
    let limit = Rlimit {
        current: maximum,
        maximum,
    };
    if let Err(error) = setrlimit(Resource::Nofile, limit) {
        // The initial limit is sufficient for some hundred children or connections.
        log::debug!("cannot raise the limit of open files: {error}");
    }
}
