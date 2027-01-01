//! A model of a change of the guest memory while a back end starts and stops, checked with loom.
//!
//! After the wait for a change, no back end may use the memory without that change. The guest would
//! otherwise use an address that the back end does not know, or a write would be missing in a
//! migration. A thread changes the memory and begins the write log. The task of the device starts
//! the back end, passes changes to it, and can restart it at any time.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-vhost-user --test memory_updates_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

#[path = "../src/memory_updates.rs"]
mod memory_updates;

use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_model_checking::{Event, Exploration, Mistake};
use kiln_vhost_user::BackEndError;
use loom::sync::Mutex;
use loom::thread;

use crate::memory_updates::{MemoryUpdates, Progress};

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    pub(crate) use kiln_model_checking::Condvar;
    pub(crate) use loom::sync::{Mutex, MutexGuard};
}

/// The requests to a back end, in place of `src/message.rs`.
mod message {
    /// The requests that the included file names.
    pub(crate) enum Request {
        /// A new memory table.
        Memory,
        /// The start or the end of the write log.
        WriteLog,
    }

    impl Request {
        pub(crate) fn name(&self) -> &'static str {
            match self {
                Self::Memory => "memory",
                Self::WriteLog => "write log",
            }
        }
    }
}

/// How a back end uses the guest memory.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Use {
    /// Whether the back end knows the file that the thread attaches to the memory.
    has_file: bool,
    /// Whether the back end logs its writes.
    is_logged: bool,
}

/// When the task reads the requested use of the memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Order {
    /// As in the production code.
    Correct,
    /// Before it records that a back end uses the memory, which is a mistake.
    TooEarly,
}

/// The device with its back end.
struct Model {
    /// The changes.
    updates: MemoryUpdates,
    /// Wakes the task.
    wakeup: Event,
    /// Whether the guest memory contains the file.
    has_file: Mutex<bool>,
    /// The use of the memory by the back end, if it serves the device.
    back_end: Mutex<Option<Use>>,
    /// When the task reads the requested use of the memory.
    order: Order,
}

impl Model {
    /// Passes the newest use of the memory to the back end, like the task at a start and after a
    /// wakeup. Returns its version.
    fn pass_newest(&self) -> u64 {
        let usage = match self.order {
            Order::Correct => self.updates.begin_use(),
            Order::TooEarly => {
                let usage = self.updates.newest();
                self.updates.report(Progress::Sending);
                usage
            }
        };
        let has_file = *self.has_file.lock().unwrap();
        *self.back_end.lock().unwrap() = Some(Use {
            has_file,
            is_logged: usage.is_logged,
        });
        self.updates.report(Progress::Used(usage.version));
        usage.version
    }

    /// Stops the back end.
    fn stop(&self) {
        *self.back_end.lock().unwrap() = None;
        self.updates.report(Progress::Unused);
    }

    /// Waits until the task has passed the change. Returns whether the back end lacks it.
    fn is_change_missing(&self, expected: Use) -> bool {
        self.wakeup.signal();
        let deadline = Instant::now().checked_add(Duration::from_secs(3600));
        let waited: Result<(), BackEndError> = self.updates.wait_until(deadline.unwrap());
        waited.unwrap();
        let used = *self.back_end.lock().unwrap();
        used.is_some_and(|used| {
            expected.has_file && !used.has_file || expected.is_logged && !used.is_logged
        })
    }
}

/// A back end that serves the device, or a restart of it, during two changes. Returns whether a
/// back end uses the memory without a change after the wait for it.
fn is_change_missed(order: Order, is_restarted: bool) -> bool {
    let model = Arc::new(Model {
        updates: MemoryUpdates::default(),
        wakeup: Event::new().unwrap(),
        has_file: Mutex::new(false),
        back_end: Mutex::new(None),
        order,
    });
    let task = {
        let model = Arc::clone(&model);
        thread::spawn(move || {
            let mut version = model.pass_newest();
            if is_restarted {
                model.stop();
                version = model.pass_newest();
            }
            while version < 2 {
                model.wakeup.wait();
                if model.updates.newest().version != version {
                    version = model.pass_newest();
                }
            }
        })
    };
    *model.has_file.lock().unwrap() = true;
    model.updates.announce();
    let mut expected = Use {
        has_file: true,
        is_logged: false,
    };
    let lacks_file = model.is_change_missing(expected);
    model.updates.log_writes(true);
    expected.is_logged = true;
    let lacks_log = model.is_change_missing(expected);
    task.join().unwrap();
    lacks_file || lacks_log
}

#[test]
fn no_back_end_lacks_a_change_after_the_wait() {
    let all = Exploration::with_preemptions(3);
    for is_restarted in [false, true] {
        assert!(!all.can_happen(move || is_change_missed(Order::Correct, is_restarted)));
        assert!(all.can_happen(move || is_change_missed(Order::TooEarly, is_restarted)));
    }
    let silent = all.with(Mistake::NoWakeups);
    assert!(silent.can_deadlock(|| _ = is_change_missed(Order::Correct, false)));
}
