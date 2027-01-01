//! Landlock rules, which restrict access to paths.
//!
//! No thread of a VM opens files once the guest can run, so the rules allow almost nothing. Files
//! that are already open stay accessible. A shared directory is served by a separate process.

use std::os::fd::BorrowedFd;
use std::path::Path;

use landlock::{
    ABI, Access, AccessFs, AccessNet, BitFlags, CompatLevel, Compatible, NetPort, PathBeneath,
    PathFd, Ruleset, RulesetAttr, RulesetCreated, RulesetCreatedAttr, RulesetError, RulesetStatus,
    Scope,
};
use log::Level;

use crate::{ConfinementError, FileAccess, PathRulesSupport, Removal, ThreadKind};

/// The newest Landlock version whose features are used, available since Linux 6.12. An older kernel
/// enforces the part that it supports.
const VERSION: ABI = ABI::V6;

impl FileAccess {
    /// Returns the Landlock access rights.
    fn rights(self) -> BitFlags<AccessFs> {
        let read = AccessFs::ReadFile | AccessFs::ReadDir;
        match self {
            Self::ReadOnly => read,
            Self::SingleFile => AccessFs::ReadFile.into(),
            Self::ReadWrite => {
                read | AccessFs::WriteFile
                    | AccessFs::Truncate
                    | AccessFs::RemoveFile
                    | AccessFs::RemoveDir
                    | AccessFs::MakeReg
                    | AccessFs::MakeDir
                    | AccessFs::MakeSym
                    | AccessFs::MakeSock
                    | AccessFs::MakeFifo
                    // For whiteouts of overlay file systems. Real devices need `CAP_MKNOD`.
                    | AccessFs::MakeChar
                    | AccessFs::Refer
            }
        }
    }
}

/// The TCP connections of a thread, before any rule allows a port.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Connections {
    /// The thread cannot connect to any port.
    None,
    /// The thread can connect to every port.
    AnyPort,
}

/// The Landlock rules of a thread, for paths, TCP ports and abstract Unix sockets.
#[derive(Debug)]
pub(crate) struct PathRules(RulesetCreated);

impl PathRules {
    /// Returns rules that deny everything, except for these connections.
    pub(crate) fn new(connections: Connections) -> Result<Self, RulesetError> {
        nothing_allowed(CompatLevel::BestEffort, connections).map(Self)
    }

    /// Allows the removal of entries from a directory and its subdirectories.
    pub(crate) fn allow_removal(
        self,
        removal: Removal,
        directory: &Path,
    ) -> Result<Self, ConfinementError> {
        let access = match removal {
            Removal::Files => AccessFs::RemoveFile,
            Removal::Directories => AccessFs::RemoveDir,
        };
        let file = PathFd::new(directory).map_err(|source| ConfinementError::Directory {
            path: directory.to_owned(),
            source,
        })?;
        Ok(Self(self.0.add_rule(PathBeneath::new(file, access))?))
    }

    /// Allows access to the files in a directory and its subdirectories.
    pub(crate) fn allow_files(
        self,
        access: FileAccess,
        directory: BorrowedFd<'_>,
    ) -> Result<Self, RulesetError> {
        let rule = PathBeneath::new(directory, access.rights());
        Ok(Self(self.0.add_rule(rule)?))
    }

    /// Allows connections to a TCP port of any host.
    pub(crate) fn allow_connections(self, port: u16) -> Result<Self, RulesetError> {
        let rule = NetPort::new(port, AccessNet::ConnectTcp);
        Ok(Self(self.0.add_rule(rule)?))
    }

    /// Applies the rules to the calling thread and to the threads that it starts.
    pub(crate) fn apply(&self) -> Result<PathRulesSupport, ConfinementError> {
        let rules = self.0.try_clone().map_err(ConfinementError::Exhausted)?;
        let support = match rules.restrict_self()?.ruleset {
            RulesetStatus::FullyEnforced => PathRulesSupport::Full,
            RulesetStatus::PartiallyEnforced => PathRulesSupport::Partial,
            RulesetStatus::NotEnforced => PathRulesSupport::Missing,
        };
        Ok(support)
    }
}

/// Logs that this host does not enforce all rules.
pub(crate) fn report(support: PathRulesSupport, kind: ThreadKind) {
    let Some(level) = level_of(support, kind) else {
        return;
    };
    let consequence = match support {
        PathRulesSupport::Missing => "has no Landlock, so only the system call filters confine",
        _ => "supports only a part of the Landlock rules for",
    };
    log::log!(
        level,
        "this host {consequence} a compromised VM process (see `kiln doctor`)"
    );
}

/// Returns the level of the report. The operator of untrusted guests has to know if the host
/// enforces no rule. Each process with a VM has one control thread, and therefore one warning.
fn level_of(support: PathRulesSupport, kind: ThreadKind) -> Option<Level> {
    let is_control = matches!(
        kind,
        ThreadKind::Control | ThreadKind::HotplugControl | ThreadKind::ForkingControl
    );
    match support {
        PathRulesSupport::Full => None,
        PathRulesSupport::Missing if is_control => Some(Level::Warn),
        PathRulesSupport::Partial | PathRulesSupport::Missing => Some(Level::Debug),
    }
}

/// Creates rules that deny everything, except for these connections. The level determines how rules
/// that the host does not support are handled.
fn nothing_allowed(
    level: CompatLevel,
    connections: Connections,
) -> Result<RulesetCreated, RulesetError> {
    let network = match connections {
        Connections::None => AccessNet::from_all(VERSION),
        Connections::AnyPort => AccessNet::BindTcp.into(),
    };
    Ruleset::default()
        .set_compatibility(level)
        .handle_access(AccessFs::from_all(VERSION))?
        .handle_access(network)?
        // Signals are not restricted. Each thread has its own Landlock domain, so the control
        // thread could not interrupt the vCPUs. The seccomp filters prevent signals to other
        // processes.
        .scope(Scope::AbstractUnixSocket)?
        .create()
}

/// Returns the degree to which this host enforces the rules. The function creates rules without
/// applying them, which takes some microseconds.
#[must_use]
pub fn path_rules_support() -> PathRulesSupport {
    if nothing_allowed(CompatLevel::HardRequirement, Connections::None).is_ok() {
        return PathRulesSupport::Full;
    }
    let oldest = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(ABI::V1))
        .and_then(Ruleset::create);
    match oldest {
        Ok(_) => PathRulesSupport::Partial,
        Err(_) => PathRulesSupport::Missing,
    }
}

#[cfg(test)]
mod tests;
