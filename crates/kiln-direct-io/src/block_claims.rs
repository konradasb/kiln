//! The order of writes to the same block.
//!
//! A write of a part of a block reads the block, changes it, and writes all of it. If another write
//! to the same block completes in between, its data would be lost, although the guest wrote to
//! different sectors. Each write therefore claims its blocks first. A write whose blocks are
//! claimed waits, without blocking its thread.
//!
//! Reads need no claim: the sectors that a write restores keep the same content.

use std::ops::Range;
use std::sync::PoisonError;

use crate::Alignment;
use crate::synchronization::{Mutex, MutexGuard};

/// The claimed blocks of a file. Several users share them, such as the queues of a disk.
#[derive(Debug)]
pub struct BlockClaims {
    /// The size of the blocks.
    alignment: Alignment,
    /// The claims.
    state: Mutex<State>,
}

/// The state of the claims.
#[derive(Debug, Default)]
struct State {
    /// The blocks of the writes in progress. No two ranges overlap.
    claimed: Vec<Range<u64>>,
    /// The users whose last claim failed.
    waiting: Vec<usize>,
}

/// The claim of a write. It must be passed to [`BlockClaims::release`] at the end of the write.
#[derive(Debug)]
#[must_use = "the blocks stay claimed until the release"]
pub struct BlockClaim(Range<u64>);

impl BlockClaims {
    /// Returns claims for a file, of which none exists yet.
    #[must_use]
    pub fn new(alignment: Alignment) -> Self {
        Self {
            alignment,
            state: Mutex::default(),
        }
    }

    /// Claims all blocks that contain a byte of the range `bytes` of the file. If one of them is
    /// claimed, this method returns nothing, and a later release returns `user`.
    pub fn claim(&self, bytes: Range<u64>, user: usize) -> Option<BlockClaim> {
        let block = u64::from(self.alignment.block_size());
        let blocks = bytes.start / block..bytes.end.div_ceil(block);
        let mut state = self.state();
        let is_free =
            |claimed: &Range<u64>| claimed.end <= blocks.start || blocks.end <= claimed.start;
        if state.claimed.iter().all(is_free) {
            state.claimed.push(blocks.clone());
            return Some(BlockClaim(blocks));
        }
        if !state.waiting.contains(&user) {
            state.waiting.push(user);
        }
        None
    }

    /// Ends a claim. Returns the users that should repeat a claim, because an earlier one failed.
    #[must_use = "the users wait for a notification"]
    pub fn release(&self, claim: BlockClaim) -> Vec<usize> {
        let BlockClaim(blocks) = claim;
        let mut state = self.state();
        let index = state.claimed.iter().position(|range| *range == blocks);
        if let Some(index) = index {
            state.claimed.swap_remove(index);
        }
        std::mem::take(&mut state.waiting)
    }

    /// Returns the state.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn no_block_has_two_claims(
            operations in prop::collection::vec((0_u64..40_000, 1_u64..20_000, any::<bool>()), 1..50),
        ) {
            let claims = BlockClaims::new(Alignment::MAX);
            let mut held: Vec<(Range<u64>, BlockClaim)> = Vec::new();
            for (start, size, is_release) in operations {
                if is_release && !held.is_empty() {
                    let (_, claim) = held.remove(0);
                    let _ = claims.release(claim);
                    continue;
                }
                let blocks = start / 4096..=(start + size - 1) / 4096;
                let is_free = held.iter().all(|(bytes, _)| {
                    let other = bytes.start / 4096..=(bytes.end - 1) / 4096;
                    other.end() < blocks.start() || blocks.end() < other.start()
                });
                let claim = claims.claim(start..start + size, 0);
                prop_assert_eq!(claim.is_some(), is_free);
                held.extend(claim.map(|claim| (start..start + size, claim)));
            }
        }
    }

    #[test]
    fn a_release_returns_each_waiting_user_once() {
        let claims = BlockClaims::new(Alignment::MAX);
        let first = claims.claim(0..512, 0).unwrap();
        assert!(claims.claim(512..1024, 1).is_none());
        assert!(claims.claim(1024..8192, 1).is_none());
        assert!(claims.claim(0..4096, 2).is_none());
        let other = claims.claim(4096..8192, 0).unwrap();
        assert_eq!(claims.release(first), [1, 2]);
        assert_eq!(claims.release(other), [0_usize; 0]);
        let again = claims.claim(512..1024, 1).unwrap();
        assert_eq!(claims.release(again), [0_usize; 0]);
    }
}
