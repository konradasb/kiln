//! The primitives for state that several threads share.
//!
//! The model of the claims, which is in `kiln-block` with their users, includes the file that uses
//! them, with the primitives of loom in place of this module.

pub(crate) use std::sync::{Mutex, MutexGuard};
