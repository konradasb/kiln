//! Guest memory and the memory barrier, as used by a virtqueue.
//!
//! The model in `tests/notification_model` includes the files of the queue, and replaces this
//! module by one that the model checker can observe.

pub(crate) use std::sync::atomic::fence;

pub(crate) use kiln_memory::{GuestMemory, HostRange, MemoryError};
