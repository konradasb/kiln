//! The primitives for state that several threads share.
//!
//! The concurrency model in `tests` includes the files that use them, with the primitives of loom
//! in place of this module.

pub(crate) use std::sync::mpsc::{Receiver, Sender, channel};

pub(crate) use kiln_event::Event;
