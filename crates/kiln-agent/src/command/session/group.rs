//! The processes of a command, which form a process group.

use std::fs;

use rustix::process::Pid;

/// Returns whether a process of this group is running. If the search is not possible, the result is
/// `true`.
pub(super) fn is_running(group: Pid) -> bool {
    let Ok(processes) = fs::read_dir("/proc") else {
        return true;
    };
    let group = group.as_raw_nonzero().get();
    processes.flatten().any(|process| {
        // This fails if the process ends during the search, and for the other files in `/proc`.
        let status = fs::read(process.path().join("stat"));
        status.is_ok_and(|status| running_group(&status) == Some(group))
    })
}

/// Returns the process group in the content of `/proc/PID/stat`, or `None` if the process has
/// exited.
fn running_group(status: &[u8]) -> Option<i32> {
    // The name of the program is in parentheses, and can contain any byte.
    let end = status.iter().rposition(|byte| *byte == b')')?;
    let fields = str::from_utf8(status.get(end..)?).ok()?;
    let mut fields = fields.split(' ').skip(1);
    let state = fields.next()?;
    let group = fields.nth(1)?.parse().ok()?;
    (!["Z", "X"].contains(&state)).then_some(group)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_group_follows_the_name_of_the_program() {
        let group = |status: &str| running_group(status.as_bytes());
        assert_eq!(group("7 (sh) S 1 5 4 0 -1"), Some(5));
        assert_eq!(group("7 (a) R 1 2 3) S 1 5 4 0 -1"), Some(5));
        assert_eq!(group("7 (sh) Z 1 5 4 0 -1"), None);
        assert_eq!(group(""), None);
        assert_eq!(running_group(b"7 (\xff) S 1 5 4"), Some(5));
    }
}
