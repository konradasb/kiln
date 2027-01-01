//! Copy-on-write overlay format for disks.
//!
//! `docs/overlay-format.md` specifies the format. An overlay is a sparse file with a map and data.
//! The map has one bit for each sector of the disk. If the bit is set, the overlay contains the
//! data of the sector. Otherwise, the sector is read from below: from frozen overlays ([`Layers`]),
//! or from the disk itself, the base.
//!
//! This crate determines positions and the order of writes, and does not transfer any data. The
//! disk device does so, with the fastest I/O interface of the host. The order is essential. If a
//! bit became durable before its data and the host crashed in between, the sector would lose its
//! content from the base. See [`Overlay::begin_commit`].
//!
//! Overlay files are untrusted. All fields are validated. No file can cause a panic, or an
//! allocation out of proportion to its size.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod commit;
mod error;
mod header;
mod layers;
mod layout;
mod overlay;
mod position;
mod sector_map;

pub use commit::{CommitOutcome, MAX_STEPS, Step, StepOutcome, SyncFailed};
pub use error::OverlayError;
pub use layers::{ContentId, Layers, MAX_LAYERS};
pub use layout::{HEADER_SIZE, SECTOR_SIZE};
pub use overlay::located::{LocatedSectors, Piece};
pub use overlay::received::{OverlayOutline, ReceivedOverlay};
pub use overlay::saving::{ChangesSince, SavedPart, SnapshotBasis, SnapshotLayer};
pub use overlay::size::OverlaySize;
pub use overlay::transfer::SectorTransfer;
pub use overlay::uncopied::UncopiedSectors;
pub use overlay::{Overlay, Place, Run, WhenNew};
pub use position::OverlayPosition;
pub use sector_map::MapPage;
