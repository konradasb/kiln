//! Models of concurrent code with deliberate mistakes, for tests with loom.
//!
//! A model that passes can also be one that checks nothing. Each model therefore runs again with a
//! `Mistake` in the production code, and must then fail. The primitives of this crate make the
//! mistake, so the production code stays as it is.
//!
//! The crate is empty without the configuration `loom`.
#![forbid(unsafe_code)]

#[cfg(loom)]
mod atomics;
#[cfg(loom)]
mod channels;
#[cfg(loom)]
mod condvar;
#[cfg(loom)]
mod event;
#[cfg(loom)]
mod exploration;

#[cfg(loom)]
pub use atomics::{AtomicBool, AtomicU64, AtomicUsize, SwappedBool};
#[cfg(loom)]
pub use channels::{Receiver, Sender, channel};
#[cfg(loom)]
pub use condvar::Condvar;
#[cfg(loom)]
pub use event::Event;
#[cfg(loom)]
pub use exploration::{Exploration, Mistake};
