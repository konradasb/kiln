//! The primitives for state that several threads share.
//!
//! The concurrency models in `tests` include the files that use them, with the primitives of loom
//! in place of this module.

pub(crate) use std::sync::atomic::AtomicU64;
pub(crate) use std::sync::{Mutex, MutexGuard};

pub(crate) use kiln_direct_io::{BlockClaim, BlockClaims};
pub(crate) use kiln_event::Event;
