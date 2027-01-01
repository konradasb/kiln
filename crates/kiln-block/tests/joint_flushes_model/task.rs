//! The task of a queue, in place of `src/task.rs`. Its handling of flushes is production code.

#[path = "../../src/task/flushes.rs"]
mod flushes;
pub(crate) mod served_queue;
