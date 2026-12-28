//! Protocol between the host and the guest agent, over vsock.
//!
//! The agent is a program in the guest that runs commands, copies files and connects to servers for
//! the host. Each connection carries one operation. The host sends a [`Request`], both sides transfer the
//! associated data, and the agent reports the result. The peers do not trust each other, so all
//! messages have a size limit. The format is simple, because the SDKs in other languages implement
//! it too.
#![forbid(unsafe_code)]

mod configuration;
mod frame;
mod messages;

pub use configuration::{
    CONFIGURATION_PATH, FIRST_EXIT_PORT, GuestConfiguration, MainProgram, NetworkConfiguration,
    ProgramInput, Start,
};
pub use frame::{MAX_CONTENT_SIZE, ProtocolError};
pub use messages::{
    AttachedProgram, Command, Control, Ending, Entry, EntryKind, FromGuest, FromHost,
    MessageReader, Reason, Refusal, Request, TerminalSize,
};

/// The vsock port of the agent. In the guest, only root can listen on ports below 1024.
pub const PORT: u32 = 1023;

#[cfg(test)]
mod tests;
