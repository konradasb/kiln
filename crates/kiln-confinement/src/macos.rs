//! The confinement of macOS.
//!
//! macOS confines a process as a whole, and no single thread. The thread that controls the process
//! installs a profile once all files are open. From then on, the profile applies to all threads,
//! including those that exist already, and cannot be removed. The other kinds of threads therefore
//! have no rules of their own.
//!
//! The profile denies everything except the operations that it lists. Files and sockets that are
//! already open remain usable.

mod profile;
#[expect(unsafe_code, reason = "no safe library installs a profile")]
mod sandbox;

use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::{PathRulesSupport, Removal, ThreadKind};
use profile::Profile;

/// The confinement of a thread, which is that of its process.
#[derive(Debug)]
pub struct Confinement {
    /// The profile of the process, or `None` for a thread that does not control the process.
    profile: Option<Profile>,
}

/// Error of a process that could not be confined.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConfinementError {
    /// The system rejected the profile. This also happens if the process is confined already, for
    /// example by the program that has started it.
    #[error("macOS rejected the sandbox profile: {0}")]
    Profile(String),
    /// The path of a rule has no meaning, because its directory does not exist.
    #[error("cannot resolve the path {}: {source}", path.display())]
    Path {
        /// The path.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
}

impl From<ConfinementError> for io::Error {
    fn from(error: ConfinementError) -> Self {
        Self::other(error)
    }
}

impl Confinement {
    /// Returns the rules for a kind of thread.
    ///
    /// # Errors
    ///
    /// Never fails, unlike on Linux.
    pub fn new(kind: ThreadKind) -> Result<Self, ConfinementError> {
        let profile = match kind {
            ThreadKind::Control | ThreadKind::HotplugControl | ThreadKind::ForkingControl => {
                Some(Profile::of_vm())
            }
            ThreadKind::Gateway => Some(Profile::new()),
            _ => None,
        };
        Ok(Self { profile })
    }

    /// Like [`Self::new`]. The process can only connect to the sockets that
    /// [`Self::allow_host_socket`] names.
    ///
    /// # Errors
    ///
    /// Never fails, unlike on Linux.
    pub fn with_host_sockets(kind: ThreadKind) -> Result<Self, ConfinementError> {
        Self::new(kind)
    }

    /// Allows the process to connect to the Unix socket at this path.
    ///
    /// # Errors
    ///
    /// Fails if the directory of the socket does not exist.
    pub fn allow_host_socket(mut self, socket: &Path) -> Result<Self, ConfinementError> {
        if let Some(profile) = &mut self.profile {
            profile.allow_connection(socket).map_err(at(socket))?;
        }
        Ok(self)
    }

    /// Allows the process to remove the file or the directory at this path.
    ///
    /// # Errors
    ///
    /// Fails if the parent directory does not exist.
    pub fn allow_removal(
        mut self,
        removal: Removal,
        path: &Path,
    ) -> Result<Self, ConfinementError> {
        if let Some(profile) = &mut self.profile {
            profile.allow_removal(removal, path).map_err(at(path))?;
        }
        Ok(self)
    }

    /// Confines the whole process permanently, if this thread controls it. All files must be open
    /// by then.
    ///
    /// # Errors
    ///
    /// Fails if the system rejects the profile.
    pub fn apply(&self) -> Result<(), ConfinementError> {
        match &self.profile {
            Some(profile) => sandbox::install(profile.text()).map_err(ConfinementError::Profile),
            None => Ok(()),
        }
    }
}

/// Returns a conversion for the error of a rule with this path.
fn at(path: &Path) -> impl FnOnce(io::Error) -> ConfinementError {
    let path = path.to_owned();
    |source| ConfinementError::Path { path, source }
}

/// Returns that this system has no Landlock rules.
#[must_use]
pub fn path_rules_support() -> PathRulesSupport {
    PathRulesSupport::Missing
}
