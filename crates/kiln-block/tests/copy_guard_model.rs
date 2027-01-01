//! Models of a disk that is copied for a snapshot while the guest writes to it, checked with loom.
//!
//! The copy must contain the data from its start, so no write may reach a sector before the sector
//! is copied, and none at the same time. No write may wait forever, also after a cancellation.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-block --test copy_guard_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

#[path = "../src/copy_guard.rs"]
#[expect(unreachable_pub, reason = "the library exports the included file")]
mod copy_guard;

use std::iter;
use std::ops::Range;
use std::sync::Arc;

use kiln_model_checking::{Exploration, Mistake};
use kiln_overlay::{Layers, Overlay, SnapshotBasis, UncopiedSectors, WhenNew};
use kiln_test_files::unlinked_file;
use loom::cell::UnsafeCell;
use loom::thread;

use crate::copy_guard::{CopyGuard, WriteOrder};
use crate::synchronization::Event;

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    pub(crate) use kiln_model_checking::Event;
    pub(crate) use loom::sync::{Mutex, MutexGuard};
}

/// The number of sectors, which are two steps of the copy.
const COUNT: u64 = 16;

/// The sectors that the guest writes to: one in each step, and the last one in the first step.
const WRITTEN: [u64; 3] = [7, 8, 0];

/// The data of the sectors in [`WRITTEN`]. Loom reports an access at the same time as a write.
#[derive(Debug)]
struct Sectors([UnsafeCell<bool>; WRITTEN.len()]);

impl Sectors {
    /// Returns sectors with the data at the start of the copy.
    fn new() -> Self {
        Self(std::array::from_fn(|_| UnsafeCell::new(false)))
    }

    /// Returns whether a write has replaced the data of any of these sectors.
    fn is_any_written(&self, sectors: &Range<u64>) -> bool {
        let data = WRITTEN.iter().zip(&self.0);
        let mut read = data.filter(|(sector, _)| sectors.contains(sector));
        // SAFETY: loom checks that no thread writes at the same time.
        read.any(|(_, data)| data.with(|data| unsafe { *data }))
    }

    /// Writes to the sector at this index in [`WRITTEN`].
    fn write(&self, index: usize) {
        // SAFETY: loom checks that no other thread accesses the data at the same time.
        self.0[index].with_mut(|data| unsafe { *data = true });
    }
}

/// The order of the steps of a copy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StepOrder {
    /// Each step is recorded after the copy of its sectors, as in `src/saving.rs`.
    CopyFirst,
    /// Each step is recorded before, which is a mistake.
    RecordFirst,
}

/// Returns the sectors of a disk, none of which are copied. A thread of the system creates the
/// overlay, because this needs half of the stack of a thread of loom.
fn uncopied() -> UncopiedSectors {
    std::thread::spawn(uncopied_of_new_overlay).join().unwrap()
}

/// Creates an overlay that contains all sectors, and returns them.
fn uncopied_of_new_overlay() -> UncopiedSectors {
    let file = unlinked_file(b"");
    let layers = Layers::open(iter::empty(), COUNT).unwrap();
    let mut overlay = Overlay::open(&file, COUNT, layers, WhenNew::Create).unwrap();
    overlay.insert(0..COUNT);
    let layer = overlay.snapshot_layer(0, SnapshotBasis::ListedLayers);
    layer.unwrap().uncopied_sectors()
}

/// Copies at most this number of steps, and then ends the copy. Returns whether the copy is
/// correct.
fn copy(guard: &CopyGuard, sectors: &Sectors, order: StepOrder, step_count: usize) -> bool {
    let mut is_correct = true;
    for _ in 0..step_count {
        let Some(step) = guard.next_urgent().or_else(|| guard.next()) else {
            break;
        };
        if order == StepOrder::RecordFirst {
            guard.finish_step(step.clone());
        }
        is_correct &= !sectors.is_any_written(&step);
        if order == StepOrder::CopyFirst {
            guard.finish_step(step);
        }
    }
    guard.end();
    is_correct
}

/// Writes to the sector at this index in [`WRITTEN`] as soon as the copy permits this. `release`
/// wakes the thread after a step of the copy.
fn write(guard: &CopyGuard, sectors: &Sectors, index: usize, release: &Event) {
    let sector = WRITTEN[index];
    while guard.order_write(sector..sector + 1) == WriteOrder::AfterCopy {
        release.wait();
    }
    sectors.write(index);
}

/// Copies a disk with this number of queues, each of which writes to a sector. Returns whether the
/// copy is wrong.
#[expect(
    clippy::arc_with_non_send_sync,
    reason = "loom checks the accesses to its cells, and runs all threads on one"
)]
fn is_copy_wrong(queue_count: usize, order: StepOrder, step_count: usize) -> bool {
    let guard = CopyGuard::new(uncopied()).unwrap();
    let sectors = Arc::new(Sectors::new());
    let releases = if queue_count == 1 {
        vec![Arc::new(guard.duplicate().unwrap())]
    } else {
        let events = iter::repeat_with(|| Arc::new(Event::new().unwrap()));
        let events: Vec<_> = events.take(queue_count).collect();
        guard.wake_tasks(&events);
        events
    };
    let queues = releases.into_iter().enumerate().map(|(index, release)| {
        let (guard, sectors) = (guard.clone(), Arc::clone(&sectors));
        thread::spawn(move || write(&guard, &sectors, index, &release))
    });
    let queues: Vec<_> = queues.collect();
    let is_correct = copy(&guard, &sectors, order, step_count);
    for queue in queues {
        queue.join().unwrap();
    }
    assert!(guard.has_ended());
    !is_correct
}

#[test]
fn no_write_reaches_a_sector_before_its_copy() {
    for (queue_count, executions) in [
        (1, Exploration::default()),
        (2, Exploration::with_preemptions(2)),
        (3, Exploration::with_preemptions(1)),
    ] {
        // The copy ends after all steps, or early.
        for step_count in [2, 1, 0] {
            let run = move || is_copy_wrong(queue_count, StepOrder::CopyFirst, step_count);
            assert!(!executions.can_happen(run), "{queue_count} queues");
        }
    }
}

#[test]
fn a_step_releases_the_writes_that_wait_for_it() {
    for queue_count in [1, 2] {
        let without_wakeups = Exploration::with_preemptions(2).with(Mistake::NoWakeups);
        assert!(without_wakeups.can_deadlock(move || {
            is_copy_wrong(queue_count, StepOrder::CopyFirst, 2);
        }));
    }
}

#[test]
#[should_panic(expected = "Causality violation")]
fn a_step_that_is_recorded_before_its_copy_is_found() {
    let wrong = Exploration::default().can_happen(|| is_copy_wrong(1, StepOrder::RecordFirst, 2));
    assert!(wrong);
}
