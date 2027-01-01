//! The primitives for state that several threads share.
//!
//! The concurrency models in `tests` include the files that use them, with the primitives of loom
//! in place of this module.

pub(crate) use std::sync::atomic::AtomicBool;
pub(crate) use std::sync::mpsc::{Receiver, Sender, channel};

pub(crate) use kiln_event::Event;
