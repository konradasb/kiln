//! The identity of a process across restarts of the host.
//!
//! The kernel assigns the ID of a process again after its end. Together with the start time of the
//! process and the ID of the boot, it is unique.

use std::{fs, io};

use serde::{Deserialize, Serialize};

/// The file with the random ID of the current boot.
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

/// The position of the start time among the fields of `/proc/PID/stat` after the name of the
/// program.
const START_TIME: usize = 19;

/// The states of a process that has ended, but whose parent has not read its exit code yet.
const ENDED: [&str; 2] = ["Z", "X"];

/// The identity of a process.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ProcessIdentity {
    /// The process ID.
    pub(super) id: u32,
    /// The time between the boot of the host and the start of the process, in clock ticks.
    start_time: u64,
    /// The ID of the boot.
    boot_id: String,
}

impl ProcessIdentity {
    /// Returns the identity of the running process with this ID.
    pub(super) fn of(id: u32) -> io::Result<Self> {
        let status = fs::read_to_string(format!("/proc/{id}/stat"))?;
        let start_time = start_time_in(&status).ok_or(io::ErrorKind::NotFound)?;
        Ok(Self {
            id,
            start_time,
            boot_id: fs::read_to_string(BOOT_ID)?.trim_end().to_owned(),
        })
    }

    /// Returns whether the process is still running.
    pub(super) fn is_running(&self) -> bool {
        Self::of(self.id).is_ok_and(|now| now == *self)
    }
}

/// Returns the start time in the text of `/proc/PID/stat`, or `None` if the process has ended.
fn start_time_in(status: &str) -> Option<u64> {
    // The name is in parentheses, and can itself contain spaces and parentheses.
    let (_, fields) = status.rsplit_once(')')?;
    let mut fields = fields.split_whitespace();
    if ENDED.contains(&fields.clone().next()?) {
        return None;
    }
    fields.nth(START_TIME)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use std::process::{self, Command};

    use super::*;

    #[test]
    fn the_start_time_follows_the_name_of_the_program() {
        let status = |state: &str| {
            format!("7 (a) b) {state} 1 7 7 0 -1 4 0 0 0 0 0 0 0 0 20 0 1 0 4711 99 9\n")
        };
        assert_eq!(start_time_in(&status("S")), Some(4711));
        assert_eq!(start_time_in(&status("Z")), None);
        assert_eq!(start_time_in("7 (a) S 1"), None);
        assert_eq!(start_time_in(""), None);
    }

    #[test]
    fn a_later_process_with_the_same_id_is_another_one() {
        let this = ProcessIdentity::of(process::id()).unwrap();
        assert!(this.is_running());
        let earlier = ProcessIdentity {
            start_time: this.start_time.wrapping_sub(1),
            ..this.clone()
        };
        assert!(!earlier.is_running());
        let of_earlier_boot = ProcessIdentity {
            boot_id: "another boot".to_owned(),
            ..this
        };
        assert!(!of_earlier_boot.is_running());
    }

    #[test]
    fn an_ended_process_is_not_running() {
        let mut child = Command::new("/proc/self/exe")
            .arg("--list")
            .stdout(process::Stdio::null())
            .spawn()
            .unwrap();
        let identity = ProcessIdentity::of(child.id());
        child.wait().unwrap();
        // The process can end before the test reads its identity.
        assert!(!identity.is_ok_and(|identity| identity.is_running()));
    }
}
