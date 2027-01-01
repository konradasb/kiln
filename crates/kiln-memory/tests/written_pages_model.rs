//! A model of the record of written pages during a copy of the memory, checked with loom.
//!
//! A snapshot or a migration repeatedly takes the record and copies the marked pages while the
//! devices write. After the last pass, with the devices at rest, the copy must have the content of
//! the memory.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-memory --test written_pages_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

// `rustfmt` formats this file as a part of the library. From here, it would not find its tests.
#[rustfmt::skip]
#[path = "../src/written_pages.rs"]
mod written_pages;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use kiln_model_checking::{Exploration, Mistake};
use kiln_units::ByteSize;
use loom::sync::atomic::AtomicU8;
use loom::thread;

use crate::written_pages::{PAGE, WrittenPages};

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    pub(crate) use kiln_model_checking::AtomicU64;
}

/// Two pages of guest memory, of which the model has one byte each.
struct Memory {
    /// The content. Writes to guest memory have no ordering, so these atomics make no mistakes.
    bytes: [AtomicU8; 2],
    /// The record.
    written: WrittenPages,
}

impl Memory {
    /// Writes to a page for a device.
    fn write(&self, page: usize, value: u8) {
        self.bytes[page].store(value, Ordering::Relaxed);
        let offset = PAGE.as_usize() * page;
        self.written.mark(offset, ByteSize::from_bytes(1));
    }

    /// Copies the pages that were written since the last pass.
    fn copy_to(&self, copy: &mut [u8; 2]) {
        let marked = self.written.take()[0];
        for (page, byte) in copy.iter_mut().enumerate() {
            if marked & 1 << page != 0 {
                *byte = self.bytes[page].load(Ordering::Relaxed);
            }
        }
    }

    /// Returns the content.
    fn content(&self) -> [u8; 2] {
        [&self.bytes[0], &self.bytes[1]].map(|byte| byte.load(Ordering::Relaxed))
    }
}

/// Copies the memory while two devices write to it. Returns whether the copy lacks a write.
fn lacks_write() -> bool {
    let memory = Arc::new(Memory {
        bytes: [AtomicU8::new(0), AtomicU8::new(0)],
        written: WrittenPages::new(ByteSize::from_bytes(2 * PAGE.as_u64())),
    });
    let devices = [1, 2].map(|value| {
        let memory = Arc::clone(&memory);
        thread::spawn(move || {
            memory.write(0, value);
            memory.write(1, value);
        })
    });
    let mut copy = [0; 2];
    memory.copy_to(&mut copy);
    for device in devices {
        device.join().unwrap();
    }
    memory.copy_to(&mut copy);
    copy != memory.content()
}

#[test]
fn a_copy_during_writes_lacks_none_of_them() {
    // All executions take 6 s, and find the same mistakes.
    let most = Exploration::with_preemptions(4);
    assert!(!most.can_happen(lacks_write));
    let relaxed = most.with(Mistake::RelaxedOrderings);
    assert!(relaxed.can_happen(lacks_write));
}
