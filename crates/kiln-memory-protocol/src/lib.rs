//! Protocol between a VM and a memory server, for guest memory on demand.
//!
//! A memory server locates the memory of a restored guest, for example in object storage. Servers
//! are third-party programs, so `docs/memory-server-protocol.md` specifies the protocol for their
//! authors. Each message is one packet with a JSON object. The object has a single field, whose
//! name is the message type.
#![forbid(unsafe_code)]

mod messages;
#[cfg(all(feature = "server", target_os = "linux"))]
mod server;

pub use messages::{Failure, KilnMessage, MemoryIdentity, Part, ServerMessage};
#[cfg(all(feature = "server", target_os = "linux"))]
pub use server::{Client, MemoryServer};

/// The first version of the protocol. The VM ends if the server closes the connection.
pub const FIRST_VERSION: u32 = 1;

/// The version from which on Kiln connects again after the server has closed the connection.
pub const RECONNECTION_VERSION: u32 = 2;

/// The supported versions of the protocol.
pub const VERSIONS: [u32; 2] = [FIRST_VERSION, RECONNECTION_VERSION];

/// The maximum size of the identity of a memory, in bytes.
pub(crate) const MAX_IDENTITY_SIZE: usize = 256;

/// The unit of positions and sizes, in bytes.
pub const PAGE_SIZE: u64 = 4096;

/// The recommended size of a provided range, in bytes: a huge page.
pub const PIECE_SIZE: u64 = 2 << 20;

/// The maximum number of `provide` messages that Kiln has not acknowledged with `taken`.
pub const WINDOW: usize = 64;

#[cfg(test)]
mod tests;
