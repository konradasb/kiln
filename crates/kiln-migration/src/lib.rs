//! Protocol for the live migration of a VM.
//!
//! The source sends the VM over one connection, and the destination answers on the same connection:
//!
//! 1. The source sends an outline: everything that the destination needs to allocate the memory and
//!    to check its host. The destination accepts it, or reports why it cannot run the VM.
//! 2. The source sends the memory while the guest runs, and pages that the guest has written since
//!    again. The same applies to the overlays that the user wants to copy. The source then pauses
//!    the guest and sends the last pages and sectors, the machine state, and the contents of
//!    temporary overlays. The destination confirms them.
//! 3. The source gives up the disk images and releases the guest. From then on, only the
//!    destination may run the guest. It reports that the guest runs, and the source ends its VM.
//!
//! This crate defines the messages and their order. It neither accesses guest memory nor connects
//! to another host. The content of the memory does not pass through it either: the caller transfers
//! it between the memory and the connection, without a copy in between. The connection must detect
//! damage, as TLS and Unix sockets do, because the messages have no checksum. Both sides treat each
//! other as untrusted: no message can cause a panic or an unbounded allocation.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod destination;
mod message;
mod source;

use std::fmt::Display;
use std::io;

use kiln_error_codes::ErrorCode;
use kiln_snapshot::RecordError;
use thiserror::Error;

pub use destination::{ArrivingVm, MigrationSink, TakenVm};
pub use message::{GuestState, MAX_PARTS, MAX_SECTORS, Offer, Refusal, SECTOR_BYTES};
pub use source::{DepartingVm, Handover, MAX_SILENCE, SentVm};

/// The version of the protocol that this crate speaks.
const PROTOCOL_VERSION: u32 = 1;

/// Reasons why a migration fails.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum MigrationError {
    /// The connection has failed.
    #[error("the connection to the other host failed: {0}")]
    Connection(#[from] io::Error),
    /// The other side does not speak the protocol.
    #[error("the other side does not send a VM: {0}")]
    NotAMigration(&'static str),
    /// The outline of the VM is invalid. The parser does not distinguish an unknown field or value
    /// from a value that exceeds a limit, so the message contains its description.
    #[error("this version cannot receive the VM, whose source may be a later version of Kiln: {0}")]
    InvalidOutline(String),
    /// The source has a later version of Kiln.
    #[error(
        "the source uses migration protocol {0}, but this version supports only \
         {PROTOCOL_VERSION}"
    )]
    TooNew(u32),
    /// The other side has violated the protocol, or the connection ended early.
    #[error("the migration was interrupted: {0}")]
    Damaged(&'static str),
    /// The destination cannot run the VM.
    #[error("the destination cannot run the VM: {0}")]
    Refused(Refusal),
}

impl MigrationError {
    /// Returns the error for an outline that the parser refuses. The description can contain text
    /// from the source, so its length is limited.
    #[must_use]
    pub fn invalid_outline(error: &impl Display) -> Self {
        Self::InvalidOutline(message::shorten(error.to_string()))
    }

    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Connection(_) | Self::Damaged(_) => ErrorCode::MigrationInterrupted,
            Self::NotAMigration(_) | Self::InvalidOutline(_) | Self::TooNew(_) => {
                ErrorCode::MigrationNotSupported
            }
            Self::Refused(_) => ErrorCode::MigrationRefused,
        }
    }
}

impl From<RecordError> for MigrationError {
    fn from(error: RecordError) -> Self {
        match error {
            RecordError::Read(error) => Self::Connection(error),
            RecordError::Damaged(problem) => Self::Damaged(problem),
            _ => Self::Damaged("a record cannot be read"),
        }
    }
}

#[cfg(test)]
mod tests;
