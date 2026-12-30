//! The file descriptors of the process: the size of their table, and the part that a guest can
//! occupy.
//!
//! The file descriptor table of a process has 64 entries initially, and Linux enlarges it when it
//! is full. In a process with several threads, this waits for an RCU grace period. The wait took up
//! to 32 ms during the restore of a small machine, which has over 60 open files, because each queue
//! has several descriptors. A process with a single thread does not wait.

use std::sync::OnceLock;

use kiln_unix_socket::GuestDescriptors;
use rustix::io::{Errno, fcntl_dupfd_cloexec};
use rustix::stdio::stdin;

/// The highest descriptor of the enlarged table. The table needs 2 KiB, and is large enough for a
/// machine with 40 queues.
const HIGHEST: i32 = 255;

/// The file descriptors that a guest can occupy. Forks and hotplug create devices in threads that
/// cannot read the limit of open files any more, because of their seccomp filters.
static GUEST_DESCRIPTORS: OnceLock<GuestDescriptors> = OnceLock::new();

/// Returns the file descriptors that a guest can occupy. They depend on the limit of open files at
/// the first call, which [`prepare_open_files`] makes before the confinement.
pub(crate) fn guest_descriptors() -> GuestDescriptors {
    *GUEST_DESCRIPTORS.get_or_init(GuestDescriptors::of_this_process)
}

/// Prepares this process for the open files of a machine: determines those that the guest can
/// cause, and enlarges the table.
pub(crate) fn prepare_open_files() {
    guest_descriptors();
    make_room_for_open_files();
}

/// Enlarges the table for a typical machine. This is effective only before the process has a second
/// thread. It is only an optimization, so errors are ignored.
fn make_room_for_open_files() {
    // The table never shrinks, so the duplicate is closed immediately. Without a standard input,
    // there is no file to duplicate.
    match fcntl_dupfd_cloexec(stdin(), HIGHEST) {
        Ok(_) | Err(Errno::BADF) => {}
        Err(error) => log::debug!(
            "cannot enlarge the file descriptor table, which may delay the start: {error}"
        ),
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn the_table_is_enlarged() {
        make_room_for_open_files();
        let status = fs::read_to_string("/proc/self/status").unwrap();
        let size = status.lines().find_map(|line| line.strip_prefix("FDSize:"));
        let size: i32 = size.unwrap().trim().parse().unwrap();
        assert!(size > HIGHEST, "{size}");
    }
}
