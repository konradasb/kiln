//! Edge-triggered epoll event loop for device threads.
//!
//! A [`Worker`] is a thread with an epoll loop that runs any number of tasks. A task never blocks,
//! and does a bounded amount of work before the next task runs. The number of threads is therefore
//! a matter of configuration, and is invisible to the tasks.
//!
//! A task that is asked to stop first completes its operations in flight. It then returns its
//! output, which is the set of queues for a device.
#![deny(unsafe_code)]
#![cfg(any(target_os = "linux", target_os = "macos"))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

#[cfg(target_os = "macos")]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the worker does not run on macOS yet")
)]
mod kernel_queue;
#[cfg(target_os = "linux")]
mod sources;
#[cfg(target_os = "linux")]
mod task;
#[cfg(target_os = "linux")]
mod worker;

#[cfg(target_os = "linux")]
pub use sources::{Source, Sources, Token};
#[cfg(target_os = "linux")]
pub use task::{Progress, Task, Wakeup};
#[cfg(target_os = "linux")]
#[cfg(any(test, feature = "stepped"))]
pub use worker::Step;
#[cfg(target_os = "linux")]
pub use worker::{RunningTask, StartingWorker, StoppingTask, TaskWaker, Worker};
