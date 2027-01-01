//! Mutual TLS gateway from TCP to the API socket of a VM.
//!
//! A [`Gateway`] accepts TCP connections. After a handshake with mutual TLS, it forwards bytes
//! without parsing them, so remote clients have the whole API, including events and the console.
//!
//! The gateway belongs in a separate process. Otherwise, the private key of the host would be in
//! the memory of a process that runs a guest.
//!
//! A client without a verified certificate gets no connection to the VM. It has a few seconds for
//! the handshake, and is dropped if another client needs its place. Many long streams do not
//! prevent short requests: some places are reserved for clients that have just been connected.
#![forbid(unsafe_code)]

mod admission;
mod connection;
mod gateway;
#[cfg(feature = "test-router")]
mod test_router;

pub use gateway::{Gateway, GatewayError, VmPresence};
pub use kiln_tls::HostCredentials;
#[cfg(feature = "test-router")]
pub use test_router::TestRouter;
