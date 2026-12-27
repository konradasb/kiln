//! Control group that limits the host resources of a VM process and its guest.
//!
//! Only version 2 of the control groups is supported. The names and values of the limits are those
//! of the kernel's interface files, and are passed through unchanged.

use std::io;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::{fs, iter};

use thiserror::Error;

use crate::JailError;

/// The conventional mount point of the control group hierarchy.
const HIERARCHY: &str = "/sys/fs/cgroup";

/// The interface file that lists the controllers enabled for the children of a group.
const CHILD_CONTROLLERS: &str = "cgroup.subtree_control";

/// The interface file that moves a process into a group. Zero stands for the writing process.
const PROCESSES: &str = "cgroup.procs";

/// A control group and its limits.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ControlGroup {
    /// The path relative to the root of the hierarchy, such as `kiln/web`.
    path: PathBuf,
    /// The limits.
    limits: Vec<ControlGroupLimit>,
}

/// One limit of a control group, written as `memory.max=1G`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ControlGroupLimit {
    /// The name of the interface file.
    file: String,
    /// The value to write to it.
    value: String,
}

/// Error for an invalid control group or an invalid limit.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum InvalidControlGroup {
    /// The path is empty or absolute, or contains `.` or `..`.
    #[error("a control group is given as a relative path without . or .., such as kiln/web")]
    Path,
    /// The limit does not consist of the interface file of a controller and a value.
    #[error("a limit consists of an interface file and a value, such as memory.max=1G")]
    Limit,
}

impl ControlGroup {
    /// Returns the group at a path. The group does not have to exist yet.
    ///
    /// # Errors
    ///
    /// Fails if the path is not strictly below the root of the hierarchy.
    pub fn new(path: &Path, limits: Vec<ControlGroupLimit>) -> Result<Self, InvalidControlGroup> {
        let mut names = path.components().peekable();
        let is_valid =
            names.peek().is_some() && names.all(|name| matches!(name, Component::Normal(_)));
        if !is_valid {
            return Err(InvalidControlGroup::Path);
        }
        Ok(Self {
            path: path.to_owned(),
            limits,
        })
    }

    /// Creates the group if it is missing, sets its limits, and moves this process into it.
    pub(crate) fn join(&self) -> Result<(), JailError> {
        self.join_in(Path::new(HIERARCHY))
    }

    /// Does the same in the hierarchy at this path.
    fn join_in(&self, hierarchy: &Path) -> Result<(), JailError> {
        let mut group = hierarchy.to_owned();
        for name in &self.path {
            for limit in &self.limits {
                enable(limit.controller(), &group)?;
            }
            group.push(name);
            match fs::create_dir(&group) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                    return Err(refused("create the control group", &group, error));
                }
                _ => {}
            }
        }
        let limits = self.limits.iter();
        let limits = limits.map(|limit| (limit.file.as_str(), limit.value.as_str()));
        // The limits are set first, so that the process never runs without them.
        for (file, value) in limits.chain(iter::once((PROCESSES, "0"))) {
            write(&group.join(file), value)?;
        }
        Ok(())
    }
}

impl ControlGroupLimit {
    /// Returns the controller of the interface file.
    fn controller(&self) -> &str {
        let (controller, _) = self.file.split_once('.').unwrap_or_default();
        controller
    }
}

impl FromStr for ControlGroupLimit {
    type Err = InvalidControlGroup;

    fn from_str(text: &str) -> Result<Self, InvalidControlGroup> {
        let (file, value) = text.split_once('=').ok_or(InvalidControlGroup::Limit)?;
        let (controller, name) = file.split_once('.').ok_or(InvalidControlGroup::Limit)?;
        // The files with the prefix `cgroup` set no limits, and could move other processes.
        let is_valid = !controller.is_empty()
            && controller != "cgroup"
            && !name.is_empty()
            && !value.is_empty()
            && !file.contains('/');
        if !is_valid {
            return Err(InvalidControlGroup::Limit);
        }
        Ok(Self {
            file: file.to_owned(),
            value: value.to_owned(),
        })
    }
}

/// Enables a controller for the children of a group.
fn enable(controller: &str, group: &Path) -> Result<(), JailError> {
    let path = group.join(CHILD_CONTROLLERS);
    let enabled = fs::read_to_string(&path);
    let enabled = enabled.map_err(|error| refused("read", &path, error))?;
    if enabled.split_whitespace().any(|name| name == controller) {
        return Ok(());
    }
    write(&path, &format!("+{controller}"))
}

/// Writes to an interface file of a control group.
fn write(path: &Path, value: &str) -> Result<(), JailError> {
    // Unlike `fs::write`, this does not create a missing file.
    let file = fs::OpenOptions::new().write(true).open(path);
    file.and_then(|mut file| io::Write::write_all(&mut file, value.as_bytes()))
        .map_err(|error| refused("write to", path, error))
}

/// Returns the error for an operation that the host refused.
fn refused(action: &'static str, path: &Path, source: io::Error) -> JailError {
    JailError::ControlGroup {
        action,
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use std::{env, process};

    use super::*;

    #[test]
    fn only_paths_below_the_hierarchy_are_groups() {
        for path in ["kiln", "kiln/web", "machine.slice/kiln-web.scope"] {
            assert!(ControlGroup::new(Path::new(path), Vec::new()).is_ok());
        }
        for path in ["", "/", "/kiln", "..", "kiln/../..", "./kiln"] {
            let group = ControlGroup::new(Path::new(path), Vec::new());
            assert_eq!(group, Err(InvalidControlGroup::Path), "{path}");
        }
    }

    #[test]
    fn a_limit_is_a_file_of_a_controller_and_a_value() {
        let limit: ControlGroupLimit = "io.max=8:16 rbps=2097152".parse().unwrap();
        assert_eq!(limit.controller(), "io");
        assert_eq!(limit.value, "8:16 rbps=2097152");
        for text in [
            "",
            "memory.max",
            "memory.max=",
            "memory=1G",
            ".max=1",
            "memory.=1",
            "cgroup.procs=1",
            "../memory.max=1",
        ] {
            let limit: Result<ControlGroupLimit, _> = text.parse();
            assert_eq!(limit, Err(InvalidControlGroup::Limit), "{text}");
        }
    }

    /// Regular files replace the interface files of the kernel. A write replaces the start of a
    /// file.
    #[test]
    fn controllers_are_enabled_on_the_way_and_limits_come_before_the_process() {
        let hierarchy = env::temp_dir().join(format!("kiln-cgroup-{}", process::id()));
        let group = hierarchy.join("kiln/web");
        fs::create_dir_all(&group).unwrap();
        let files = [
            ("cgroup.subtree_control", "cpu memory"),
            ("kiln/cgroup.subtree_control", ""),
            ("kiln/web/memory.max", ""),
            ("kiln/web/cgroup.procs", ""),
        ];
        for (file, content) in files {
            fs::write(hierarchy.join(file), content).unwrap();
        }
        let read = |file: &str| fs::read_to_string(hierarchy.join(file)).unwrap();
        let join = |limit: &str| {
            let limits = vec![limit.parse().unwrap()];
            let group = ControlGroup::new(Path::new("kiln/web"), limits).unwrap();
            group.join_in(&hierarchy)
        };

        let refused = join("memory.unknown=1");
        assert!(
            matches!(refused, Err(JailError::ControlGroup { .. })),
            "{refused:?}"
        );
        assert_eq!(read("kiln/web/cgroup.procs"), "");

        join("memory.max=1G").unwrap();
        assert_eq!(read("cgroup.subtree_control"), "cpu memory");
        assert_eq!(read("kiln/cgroup.subtree_control"), "+memory");
        assert_eq!(read("kiln/web/memory.max"), "1G");
        assert_eq!(read("kiln/web/cgroup.procs"), "0");
        fs::remove_dir_all(&hierarchy).unwrap();
    }
}
