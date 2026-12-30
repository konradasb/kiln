//! The process groups of a command.
//!
//! The first process of a command creates a session. An interactive shell creates a process group
//! in this session for each of its jobs.

use std::collections::HashSet;
use std::fs;

use rustix::process::Pid;

/// Returns the process groups of this session that have a running process, or `None` if the search
/// is not possible.
pub(super) fn of_session(session: Pid) -> Option<HashSet<Pid>> {
    let processes = fs::read_dir("/proc").ok()?.flatten();
    let groups = processes.filter_map(|process| {
        // This fails if the process ends during the search, and for the other files in `/proc`.
        let status = fs::read(process.path().join("stat")).ok()?;
        let running = Membership::of_running(&status)?;
        (running.session == session).then_some(running.group)
    });
    Some(groups.collect())
}

/// The process group and the session of a process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Membership {
    /// The ID of the process group.
    group: Pid,
    /// The ID of the session.
    session: Pid,
}

impl Membership {
    /// Parses the content of `/proc/PID/stat`. Returns `None` if the process has exited, or if it
    /// belongs to the kernel.
    fn of_running(status: &[u8]) -> Option<Self> {
        // The name of the program is in parentheses, and can contain any byte.
        let end = status.iter().rposition(|byte| *byte == b')')?;
        let fields = str::from_utf8(status.get(end..)?).ok()?;
        let mut fields = fields.split(' ').skip(1);
        let state = fields.next()?;
        let _parent = fields.next()?;
        // An ID is 0 for the kernel, and can be -1 for a process that is exiting.
        let mut id = || {
            let id = fields.next()?.parse().ok()?;
            (id > 0).then(|| Pid::from_raw(id)).flatten()
        };
        let (group, session) = (id()?, id()?);
        (!["Z", "X"].contains(&state)).then_some(Self { group, session })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ids_follow_the_name_of_the_program() {
        let ids = |status: &[u8]| {
            let running = Membership::of_running(status)?;
            Some((running.group.as_raw_pid(), running.session.as_raw_pid()))
        };
        assert_eq!(ids(b"7 (sh) S 1 5 4 0 -1"), Some((5, 4)));
        assert_eq!(ids(b"7 (a) R 1 2 3) S 1 5 4 0 -1"), Some((5, 4)));
        assert_eq!(ids(b"7 (\xff) S 1 5 4"), Some((5, 4)));
        assert_eq!(ids(b"7 (sh) Z 1 5 4 0 -1"), None);
        assert_eq!(ids(b"7 (sh) X 0 -1 -1 0 -1"), None);
        assert_eq!(ids(b"7 (sh) S 0 -1 -1 0 -1"), None);
        assert_eq!(ids(b"2 (kthreadd) S 0 0 0 0 -1"), None);
        assert_eq!(ids(b""), None);
    }
}
