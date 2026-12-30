//! The confinement of macOS.
//!
//! macOS confines a process as a whole, and no single thread. Kiln does not confine its
//! process yet, and `kiln run` warns about this. See decision 0261.
#![expect(
    clippy::must_use_candidate,
    reason = "no function can fail yet, unlike those of Linux"
)]

use std::io;
use std::path::Path;

use thiserror::Error;

use crate::{PathRulesSupport, Removal, ThreadKind};

/// The confinement of a thread, which is that of its process.
#[derive(Debug)]
pub struct Confinement {
    /// The kind of the thread.
    kind: ThreadKind,
}

/// Error of a thread that could not be confined. It does not occur, because nothing is confined.
#[derive(Debug, Error)]
pub enum ConfinementError {}

impl From<ConfinementError> for io::Error {
    fn from(error: ConfinementError) -> Self {
        match error {}
    }
}

impl Confinement {
    /// Returns the confinement for a kind of thread.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn new(kind: ThreadKind) -> Result<Self, ConfinementError> {
        Ok(Self { kind })
    }

    /// Like [`Self::new`], for a thread that also connects to Unix sockets of the host.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn with_host_sockets(kind: ThreadKind) -> Result<Self, ConfinementError> {
        Self::new(kind)
    }

    /// Has no effect, because the thread can access all files of the user.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn allow_removal(
        self,
        _removal: Removal,
        _directory: &Path,
    ) -> Result<Self, ConfinementError> {
        Ok(self)
    }

    /// Confines nothing, because macOS cannot confine a single thread. The control thread, of which
    /// each VM has one, warns the user.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn apply(&self) -> Result<(), ConfinementError> {
        if is_of_control_thread(self.kind) {
            log::warn!(
                "Kiln does not confine its process on macOS yet: run only trusted code in this VM"
            );
        }
        Ok(())
    }
}

/// Returns whether a thread of this kind controls a VM.
fn is_of_control_thread(kind: ThreadKind) -> bool {
    matches!(
        kind,
        ThreadKind::Control | ThreadKind::HotplugControl | ThreadKind::ForkingControl
    )
}

/// Returns that this system has no rules for the paths of a thread.
#[must_use]
pub fn path_rules_support() -> PathRulesSupport {
    PathRulesSupport::Missing
}
