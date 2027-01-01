//! Edge-triggered event loop for device threads.
//!
//! A [`Worker`] is a thread with an event loop that runs any number of tasks. A task never blocks,
//! and does a bounded amount of work before the next task runs. The number of threads is therefore
//! a matter of configuration, and is invisible to the tasks.
//!
//! A task that is asked to stop first completes its operations in flight. It then returns its
//! output, which is the set of queues for a device.
#![deny(unsafe_code)]
#![cfg(any(target_os = "linux", target_os = "macos"))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

// Each system has a module with the same names, which registers files and waits for them.
#[cfg(target_os = "linux")]
mod epoll;
#[cfg(target_os = "macos")]
mod kernel_queue;
mod sources;
mod synchronization;
mod task;
mod worker;

#[cfg(target_os = "linux")]
use epoll as system;
#[cfg(target_os = "macos")]
use kernel_queue as system;

pub use sources::{Source, Sources, Token};
pub use task::{Progress, Task, Wakeup};
#[cfg(any(test, feature = "stepped"))]
pub use worker::Step;
pub use worker::{PreparedTask, RunningTask, StartingWorker, StoppingTask, TaskWaker, Worker};
