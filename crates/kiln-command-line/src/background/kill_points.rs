//! The moments of a change at which a test kills the command.
//!
//! A kill at a random time rarely hits the short periods in which the state of a VM and its record
//! differ. A test therefore starts a second copy of itself, which kills itself at one point.
//! Outside of tests, a point has no effect.

/// A moment between two steps of a change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum KillPoint {
    /// The directory of the VM names the new overlays of a fork.
    ForkAnnounced,
    /// The directories of the children contain their descriptions.
    ChildrenAnnounced,
    /// The process has answered the request for a fork.
    Forked,
    /// The record of the VM names its overlays after a fork.
    ForkRecorded,
    /// The first child is recorded.
    ChildRecorded,
    /// The record contains a device that the VM does not have yet.
    DeviceRecorded,
    /// The VM has a new device.
    DeviceAdded,
    /// The record contains new settings that the VM does not have yet.
    UpdateRecorded,
    /// The VM has the new settings.
    Updated,
    /// The directory of the VM names a merged layer.
    MergeAnnounced,
    /// The VM uses a merged layer that the record does not contain yet.
    LayersReplaced,
    /// The directory of the VM contains the file for a migration.
    MigrationBegun,
    /// The guest runs at the destination.
    Migrated,
}

/// Does nothing.
#[cfg(not(test))]
#[inline]
pub(super) fn reach(_point: KillPoint) {}

/// Kills this process if the test has selected this point for it.
#[cfg(test)]
pub(super) fn reach(point: KillPoint) {
    use rustix::process::{Signal, getpid, kill_process};

    if std::env::var(tests::SELECTED).is_ok_and(|selected| selected == format!("{point:?}")) {
        kill_process(getpid(), Signal::KILL).unwrap();
        // The signal can end the other threads first.
        loop {
            std::thread::park();
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::env;
    use std::os::unix::process::ExitStatusExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::*;

    /// The environment variable with the selected point.
    pub(super) const SELECTED: &str = "KILN_TEST_KILL_POINT";

    /// The environment variable with the directory of the test.
    const DIRECTORY: &str = "KILN_TEST_DIRECTORY";

    /// Runs the ignored test `command` in another process, and kills this process at `point`. The
    /// test must get its directory from [`directory_of_command`]. This directory contains the
    /// runtime directory `kiln` and the image store `images`.
    pub(in crate::background) fn kill_at(point: KillPoint, command: &str, directory: &Path) {
        let mut test = Command::new(env::current_exe().unwrap());
        test.args(["--exact", "--ignored", "--nocapture", command]);
        test.env(SELECTED, format!("{point:?}"));
        test.env("XDG_RUNTIME_DIR", directory);
        test.env("KILN_IMAGES", directory.join("images"));
        let output = test.env(DIRECTORY, directory).output().unwrap();
        assert_eq!(output.status.signal(), Some(9), "{point:?}: {output:?}");
    }

    /// Returns the directory of the test that has started this process, if there is one.
    pub(in crate::background) fn directory_of_command() -> Option<PathBuf> {
        env::var_os(DIRECTORY).map(PathBuf::from)
    }
}
