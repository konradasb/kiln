//! A model of writes from several queues to the same blocks, checked with loom.
//!
//! A write of a part of a block reads the block, changes it, and writes all of it. No write may
//! restore old data of another one, and no queue may wait forever for a block: loom reports that as
//! a deadlock.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-block --test block_order_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

// `rustfmt` formats this file as a part of the library. From here, it would not find its tests.
#[rustfmt::skip]
#[path = "../../kiln-direct-io/src/block_claims.rs"]
#[expect(unreachable_pub, reason = "the library exports the included file")]
mod block_claims;
#[path = "../src/block_order.rs"]
mod block_order;

use std::ops::Range;
use std::sync::Arc;

use kiln_direct_io::Alignment;
use kiln_model_checking::{Exploration, Mistake};
use kiln_overlay::SECTOR_SIZE;
use loom::sync::Mutex;
use loom::thread;

use crate::block_order::QueueClaims;
use crate::synchronization::Event;

/// The primitives of loom, in place of `src/synchronization.rs` of both crates.
mod synchronization {
    pub(crate) use kiln_model_checking::Event;
    pub(crate) use loom::sync::{Mutex, MutexGuard};

    pub(crate) use crate::block_claims::{BlockClaim, BlockClaims};
}

/// The size of a block in sectors.
const BLOCK: usize = 8;

/// The number of sectors of the disk, which are two blocks.
const SECTORS: usize = 2 * BLOCK;

/// The disk, in place of `src/disk.rs`.
struct Disk {
    /// A number for each sector. A system call is atomic for the model, but not a pair of them.
    sectors: Mutex<[u8; SECTORS]>,
}

impl Disk {
    /// Returns the alignment of a file whose blocks are larger than a sector.
    #[expect(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        reason = "the signature is that of the production code"
    )]
    fn alignment(&self) -> Option<Alignment> {
        Some(Alignment::MAX)
    }

    /// Writes `value` to these sectors, in whole blocks.
    fn write(&self, sectors: Range<usize>, value: u8) {
        let blocks = sectors.start / BLOCK * BLOCK..sectors.end.next_multiple_of(BLOCK);
        let mut content = *self.sectors.lock().unwrap();
        content[sectors].fill(value);
        self.sectors.lock().unwrap()[blocks.clone()].copy_from_slice(&content[blocks]);
    }
}

/// Has each queue write its number to its sectors, one range after the other. Each range is given
/// by its start and its end. Returns whether a write is lost.
fn loses_write(queues: &'static [&'static [[usize; 2]]], claims_blocks: bool) -> bool {
    let disk = Arc::new(Disk {
        sectors: Mutex::new([0; SECTORS]),
    });
    let events = queues.iter().map(|_| Arc::new(Event::new().unwrap()));
    let wakeups: Vec<_> = events.collect();
    let claims = QueueClaims::for_queues(&disk, queues.len(), &wakeups);
    let tasks = (1..).zip(claims).zip(queues).zip(wakeups);
    let tasks = tasks.map(|(((number, claims), writes), wakeup)| {
        let disk = Arc::clone(&disk);
        thread::spawn(move || {
            for &[start, end] in *writes {
                let sectors = start..end;
                if !claims_blocks {
                    disk.write(sectors, number);
                    continue;
                }
                let bytes = [start, end].map(|sector| u64::try_from(sector).unwrap() * SECTOR_SIZE);
                let claim = loop {
                    match claims.claim(bytes[0]..bytes[1]) {
                        Some(claim) => break claim,
                        None => wakeup.wait(),
                    }
                };
                disk.write(sectors, number);
                claims.release(claim);
            }
        })
    });
    let tasks: Vec<_> = tasks.collect();
    for task in tasks {
        task.join().unwrap();
    }
    let content = *disk.sectors.lock().unwrap();
    let mut expected = [0; SECTORS];
    for (number, writes) in (1..).zip(queues) {
        for &[start, end] in *writes {
            expected[start..end].fill(number);
        }
    }
    content != expected
}

/// Two queues with two writes each. The second writes of both use the first block of the other.
const TWO_QUEUES: [&[[usize; 2]]; 2] = [&[[0, 1], [8, 9]], &[[10, 12], [2, 4]]];

/// A write to both blocks, and two other queues with a write to one of them each.
const THREE_QUEUES: [&[[usize; 2]]; 3] = [&[[7, 9]], &[[0, 2]], &[[10, 12]]];

#[test]
fn writes_of_two_queues_to_the_same_blocks_are_not_lost() {
    // All executions take 4 s, and find the same mistakes.
    let most = Exploration::with_preemptions(4);
    assert!(!most.can_happen(|| loses_write(&TWO_QUEUES, true)));
    assert!(most.can_happen(|| loses_write(&TWO_QUEUES, false)));
    let silent = most.with(Mistake::NoWakeups);
    assert!(silent.can_deadlock(|| _ = loses_write(&TWO_QUEUES, true)));
}

/// Three queues have too many executions without a limit of the preemptions.
#[test]
fn no_queue_waits_forever_for_a_block() {
    let most = Exploration::with_preemptions(3);
    assert!(!most.can_happen(|| loses_write(&THREE_QUEUES, true)));
}
