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

pub use messages::{Failure, KilnMessage, Part, ServerMessage};
#[cfg(all(feature = "server", target_os = "linux"))]
pub use server::{Client, MemoryServer};

/// The protocol version.
pub const VERSION: u32 = 1;

/// The unit of positions and sizes, in bytes.
pub const PAGE_SIZE: u64 = 4096;

/// The recommended size of a provided range, in bytes: a huge page.
pub const PIECE_SIZE: u64 = 2 << 20;

/// The maximum number of `provide` messages that Kiln has not acknowledged with `taken`.
pub const WINDOW: usize = 64;

#[cfg(test)]
mod tests;
