//! The confinement of macOS.
//!
//! macOS confines a process as a whole, and no single thread. Kiln does not confine its
//! process yet, and `kiln run` warns about this. See decision 0261.
#![expect(
    clippy::must_use_candidate,
    reason = "no function can fail yet, unlike those of Linux"
)]

use std::io;

use thiserror::Error;

use crate::ThreadKind;

/// The confinement of a thread, which is that of its process.
#[derive(Debug)]
pub struct Confinement {
    /// The kind of the thread.
    _kind: ThreadKind,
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
        Ok(Self { _kind: kind })
    }

    /// Like [`Self::new`], for a thread that also connects to Unix sockets of the host.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn with_host_sockets(kind: ThreadKind) -> Result<Self, ConfinementError> {
        Self::new(kind)
    }

    /// Has no effect, because macOS cannot confine a single thread.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn apply(&self) -> Result<(), ConfinementError> {
        Ok(())
    }
}
