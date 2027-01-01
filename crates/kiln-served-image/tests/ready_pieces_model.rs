//! A model of reads of an image while a server provides its pieces, checked with loom.
//!
//! A disk must not read a piece from the cache file before the server has written it: the file has
//! a hole there, which the guest would receive as zeros. No read may wait forever for a piece that
//! the file contains: loom reports that as a deadlock. The fork of a VM copies the set of ready
//! pieces at any time, and must not find a piece in it too early either.
//!
//! The order of the steps is that of `lib.rs`, `fetching.rs` and the reads in `kiln-block`.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-served-image --test ready_pieces_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

// `rustfmt` formats this file as a part of the library. From here, it would not find its tests.
#[rustfmt::skip]
#[path = "../src/piece_set.rs"]
#[expect(dead_code, reason = "the model uses only a part of the included file")]
mod piece_set;
#[path = "../src/want.rs"]
#[expect(
    dead_code,
    unreachable_pub,
    reason = "the library exports a part of the included file"
)]
mod want;

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use kiln_model_checking::{Exploration, Mistake};
use loom::sync::Mutex;
use loom::sync::atomic::AtomicBool;
use loom::thread;

use crate::piece_set::PieceSet;
use crate::synchronization::Event;
use crate::want::{Outcome, Want, Wants};

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    use std::sync::atomic::Ordering;

    pub(crate) use kiln_model_checking::{AtomicU64, Event};
    use loom::sync::atomic::AtomicBool;

    /// A value that is set once, with the ordering that the standard library guarantees.
    #[derive(Debug)]
    pub(crate) struct OnceLock<T> {
        /// Whether the value is set.
        is_set: AtomicBool,
        /// The value.
        value: std::sync::OnceLock<T>,
    }

    impl<T> OnceLock<T> {
        pub(crate) fn new() -> Self {
            Self {
                is_set: AtomicBool::new(false),
                value: std::sync::OnceLock::new(),
            }
        }

        pub(crate) fn get(&self) -> Option<&T> {
            let is_set = self.is_set.load(Ordering::Acquire);
            is_set.then(|| self.value.get()).flatten()
        }

        pub(crate) fn set(&self, value: T) -> Result<(), T> {
            let result = self.value.set(value);
            self.is_set.store(true, Ordering::Release);
            result
        }
    }
}

/// The pieces that the guest reads. Their bits are in two words of the set.
const PIECES: Range<u64> = 63..65;

/// When the server reports a piece.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Order {
    /// After the write of its data.
    DataFirst,
    /// Before the write, which is a mistake.
    ReportFirst,
}

/// The image and its server.
struct Model {
    /// Whether the file contains each of [`PIECES`]. The accesses to a file have no ordering of
    /// their own.
    file: [AtomicBool; 2],
    /// The set under test.
    ready: PieceSet,
    /// The reads that wait.
    wants: Mutex<Wants>,
    /// Wakes the task that fetches pieces.
    fetcher: Event,
    /// Whether the read of the guest is complete.
    is_read: AtomicBool,
}

impl Model {
    /// Returns an image without pieces.
    fn new() -> Self {
        Self {
            file: [AtomicBool::new(false), AtomicBool::new(false)],
            ready: PieceSet::new(PIECES.end),
            wants: Mutex::default(),
            fetcher: Event::new().unwrap(),
            is_read: AtomicBool::new(false),
        }
    }

    /// Returns whether the file lacks one of the pieces.
    fn has_hole(&self) -> bool {
        let mut pieces = self.file.iter();
        pieces.any(|piece| !piece.load(Ordering::Relaxed))
    }

    /// Ends the reads whose pieces are ready, like `FetchTask::settle`.
    fn settle(&self) {
        let is_ready = |want: &Want| self.ready.contains(&want.numbers);
        let mut wants = self.wants.lock().unwrap();
        wants.settle(|want| is_ready(want).then_some(Outcome::Ready));
    }

    /// Provides all pieces, and then serves reads until the guest needs no more.
    fn fetch(&self, order: Order) {
        for (piece, number) in self.file.iter().zip(PIECES) {
            let insert = || self.ready.insert(&(number..number + 1));
            if order == Order::ReportFirst {
                insert();
            }
            piece.store(true, Ordering::Relaxed);
            if order == Order::DataFirst {
                insert();
            }
            self.settle();
        }
        while !self.is_read.load(Ordering::Acquire) {
            self.fetcher.wait();
            self.settle();
        }
    }

    /// Reads the pieces for the guest as soon as they are ready. Returns whether the file has a
    /// hole there.
    fn reads_hole(&self) -> bool {
        if !self.ready.contains(&PIECES) {
            let event = Arc::new(Event::new().unwrap());
            let want = Arc::new(Want::new(PIECES, Arc::clone(&event)));
            self.wants.lock().unwrap().add(&want);
            self.fetcher.signal();
            while want.outcome().is_none() {
                event.wait();
            }
        }
        let has_hole = self.has_hole();
        self.is_read.store(true, Ordering::Release);
        self.fetcher.signal_always();
        has_hole
    }
}

/// Reads the pieces while the server provides them. Returns whether the guest or the fork of the VM
/// reads a hole.
fn reads_hole(order: Order, has_fork: bool) -> bool {
    let model = Arc::new(Model::new());
    let fetcher = {
        let model = Arc::clone(&model);
        thread::spawn(move || model.fetch(order))
    };
    let fork = has_fork.then(|| {
        let model = Arc::clone(&model);
        thread::spawn(move || model.ready.clone().contains(&PIECES) && model.has_hole())
    });
    let is_hole = model.reads_hole();
    let is_hole_in_fork = fork.is_some_and(|fork| fork.join().unwrap());
    fetcher.join().unwrap();
    is_hole || is_hole_in_fork
}

#[test]
fn a_read_waits_for_the_data_of_its_pieces() {
    let all = Exploration::with_preemptions(3);
    assert!(!all.can_happen(|| reads_hole(Order::DataFirst, false)));
    assert!(all.can_happen(|| reads_hole(Order::ReportFirst, false)));
    let relaxed = all.with(Mistake::RelaxedOrderings);
    assert!(relaxed.can_happen(|| reads_hole(Order::DataFirst, false)));
    let silent = all.with(Mistake::NoWakeups);
    assert!(silent.can_deadlock(|| _ = reads_hole(Order::DataFirst, false)));
}

/// The model with a third thread has too many executions for three preemptions.
#[test]
fn a_fork_copies_no_piece_before_its_data() {
    let most = Exploration::with_preemptions(2);
    assert!(!most.can_happen(|| reads_hole(Order::DataFirst, true)));
}
