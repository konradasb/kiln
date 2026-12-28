//! Edge-triggered epoll event loop for device threads.
//!
//! A [`Worker`] is a thread with an epoll loop that runs any number of tasks. A task never blocks,
//! and does a bounded amount of work before the next task runs. The number of threads is therefore
//! a matter of configuration, and is invisible to the tasks.
//!
//! A task that is asked to stop first completes its operations in flight. It then returns its
//! output, which is the set of queues for a device.
#![deny(unsafe_code)]
#![cfg(target_os = "linux")]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod sources;
mod task;
mod worker;

pub use sources::{Source, Sources, Token};
pub use task::{Progress, Task, Wakeup};
#[cfg(any(test, feature = "stepped"))]
pub use worker::Step;
pub use worker::{RunningTask, StartingWorker, StoppingTask, TaskWaker, Worker};
