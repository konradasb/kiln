//! Protocol between a VM and a disk server, for disk images on demand.
//!
//! A disk server fetches the image of a disk, for example from object storage, into a file that it
//! shares with Kiln. Servers are third-party programs, so `docs/disk-server-protocol.md` specifies
//! the protocol for their authors. Each message is one packet with a JSON object. The object has a
//! single field, whose name is the message type.
#![forbid(unsafe_code)]

#[cfg(all(feature = "client", target_os = "linux"))]
mod greeting;
mod messages;
mod pieces;
#[cfg(all(feature = "server", target_os = "linux"))]
mod server;

#[cfg(all(feature = "client", target_os = "linux"))]
pub use greeting::greet;
pub use messages::{Failure, KilnMessage, Part, ServerMessage};
pub use pieces::{InvalidPieces, Pieces};
#[cfg(all(feature = "server", target_os = "linux"))]
pub use server::{Client, DiskServer};

/// The protocol version.
pub const VERSION: u32 = 1;

#[cfg(test)]
mod tests;
