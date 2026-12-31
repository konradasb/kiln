//! The migration of a VM to another process, usually on another host.
//!
//! A migration is a snapshot whose target is a connection, so most of the work is that of
//! [`snapshot`](crate::snapshot): the copy of the memory while the guest runs, the pause, and the
//! state of the machine. Two things are different:
//!
//! - The destination checks the VM first. Its answer decides whether the memory is sent.
//! - The VM belongs to the destination afterwards. The thread that owns the VM unlocks its disk
//!   images, and only then does the loader thread release the guest. A request to cancel the
//!   migration arrives at the same thread, so it is either early enough, or too late and ignored.
//!
//! `docs/decisions/0175-live-migration-by-precopy.md` has the protocol.

use kiln_snapshot::Description;

mod arrival;
mod connection;
mod early_allocation;
mod memory_transfer;
mod outline;
mod overlay_sender;
mod received_overlays;
mod target;

pub use arrival::{ArrivedVm, ArrivingVm};
pub(crate) use connection::MigrationConnection;
pub(crate) use memory_transfer::{MemorySender, ZeroPages};
pub(crate) use outline::{CopiedOverlay, Outline};
pub(crate) use overlay_sender::{OverlayPass, OverlaySender};
pub use target::MigrationTarget;

/// A VM that has arrived at the destination completely.
pub(crate) type SentVm = kiln_migration::SentVm<MigrationConnection, MigrationConnection>;

/// A VM that has arrived at the destination, and must be released next. A drop cancels the
/// migration.
#[derive(Debug)]
pub struct UnreleasedVm {
    /// The description of the VM at the pause.
    pub(crate) description: Description,
    /// The VM.
    pub(crate) vm: Box<SentVm>,
}
