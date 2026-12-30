//! The identity of a process across restarts of the host.
//!
//! The kernel assigns the ID of a process again after its end. Together with the start time of the
//! process and the ID of the boot, it is unique.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "no safe library describes a process")]
mod macos;

use std::io;

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
pub(super) use system::has_as_input;

/// The identity of a process.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ProcessIdentity {
    /// The process ID.
    pub(super) id: u32,
    /// The start time of the process. The origin and the unit depend on the system.
    start_time: u64,
    /// The ID of the boot.
    boot_id: String,
}

impl ProcessIdentity {
    /// Returns the identity of the running process with this ID.
    pub(super) fn of(id: u32) -> io::Result<Self> {
        Ok(Self {
            id,
            start_time: system::start_time(id)?,
            boot_id: system::boot_id()?,
        })
    }

    /// Returns whether the process is still running.
    pub(super) fn is_running(&self) -> bool {
        Self::of(self.id).is_ok_and(|now| now == *self)
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::process::{self, Command};

    use super::*;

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
        let mut child = Command::new(env::current_exe().unwrap())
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
