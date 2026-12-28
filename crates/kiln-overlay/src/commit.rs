//! The commit protocol, which makes an overlay durable.
//!
//! Without a sync, writes to a file can reach the storage in any order. A commit therefore syncs
//! the data first, then writes the map, and then syncs the map. After a crash of the host at any
//! point, the data of every set bit exists. A torn write of a map page is harmless, because bits
//! are only ever set, so every part of the page is valid.
//!
//! A commit covers the writes that were complete when it began. Later writes continue during the
//! commit, and belong to the next one.
//!
//! After a failed sync, Linux discards the data that it could not write, and the next sync
//! succeeds. Therefore, no commit succeeds after a failed sync. Otherwise, the guest would assume
//! that its data is durable.

use std::sync::Arc;

use thiserror::Error;

use crate::layout::Layout;
use crate::sector_map::{MapPage, SectorMap};

/// The maximum number of concurrent steps of a commit.
pub const MAX_STEPS: u16 = 16;

/// An I/O operation on the file of an overlay.
#[derive(Clone, Debug)]
pub enum Step {
    /// Make all previous writes durable, as with `fdatasync`.
    Sync,
    /// Write a map page.
    WritePage {
        /// The position in the file.
        position: u64,
        /// The content of the page.
        page: Arc<MapPage>,
    },
}

/// The result of a step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StepOutcome {
    /// The step is complete.
    Done,
    /// The step failed, or was completed only partially.
    Failed,
}

/// The result of a commit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommitOutcome {
    /// All writes that were complete at the start of the commit are durable.
    Durable,
    /// Some of these writes may be lost if the host crashes.
    Failed,
}

/// Error after a failed sync: an unknown part of the overlay may be lost.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("a previous sync of the overlay failed, so data may be lost")]
pub struct SyncFailed;

/// The state of the commits of an overlay.
#[derive(Debug, Default)]
pub(crate) struct Committer {
    /// The active commit.
    current: Option<Commit>,
    /// Whether a sync has failed.
    has_lost_data: bool,
}

/// A commit.
#[derive(Debug)]
struct Commit {
    /// The map pages to write, with their indices.
    pages: Vec<(u64, Arc<MapPage>)>,
    /// The current phase.
    phase: Phase,
}

/// The phase of a commit.
#[derive(Clone, Copy, Debug)]
enum Phase {
    /// The sync of the data has not started.
    BeforeDataSync,
    /// The sync of the data is in progress.
    SyncingData,
    /// The map pages are being written.
    WritingMap {
        /// The number of started page writes.
        begun: usize,
        /// The number of page writes in progress.
        in_flight: u16,
        /// Whether a page write has failed.
        has_failed: bool,
    },
    /// The sync of the map is in progress.
    SyncingMap,
}

impl Committer {
    /// Returns whether a commit is active.
    #[cfg(test)]
    pub(crate) fn is_active(&self) -> bool {
        self.current.is_some()
    }

    /// Returns whether a sync has failed, so that data may be lost.
    pub(crate) fn has_lost_data(&self) -> bool {
        self.has_lost_data
    }

    /// Begins a commit, unless one is active.
    pub(crate) fn begin(&mut self, map: &mut SectorMap) -> Result<(), SyncFailed> {
        if self.has_lost_data {
            return Err(SyncFailed);
        }
        self.current.get_or_insert_with(|| Commit {
            pages: map.take_changed(),
            phase: Phase::BeforeDataSync,
        });
        Ok(())
    }

    /// Returns the next step that can start now.
    pub(crate) fn next_step(&mut self) -> Option<Step> {
        let Commit { pages, phase } = self.current.as_mut()?;
        match phase {
            Phase::BeforeDataSync => {
                *phase = Phase::SyncingData;
                Some(Step::Sync)
            }
            Phase::WritingMap {
                begun,
                in_flight,
                has_failed: false,
            } => match pages.get(*begun) {
                Some((index, page)) if *in_flight < MAX_STEPS => {
                    *begun = begun.saturating_add(1);
                    *in_flight = in_flight.saturating_add(1);
                    Some(Step::WritePage {
                        position: Layout::page_position(*index),
                        page: Arc::clone(page),
                    })
                }
                None if *in_flight == 0 => {
                    *phase = Phase::SyncingMap;
                    Some(Step::Sync)
                }
                _ => None,
            },
            Phase::WritingMap { .. } | Phase::SyncingData | Phase::SyncingMap => None,
        }
    }

    /// Records the result of a step. Returns the result of the commit after its last step.
    pub(crate) fn end_step(
        &mut self,
        map: &mut SectorMap,
        outcome: StepOutcome,
    ) -> Option<CommitOutcome> {
        let commit = self.current.as_mut()?;
        let is_done = outcome == StepOutcome::Done;
        let ended = match &mut commit.phase {
            Phase::BeforeDataSync => None,
            Phase::SyncingData | Phase::SyncingMap if !is_done => {
                self.has_lost_data = true;
                Some(CommitOutcome::Failed)
            }
            Phase::SyncingData if !commit.pages.is_empty() => {
                commit.phase = Phase::WritingMap {
                    begun: 0,
                    in_flight: 0,
                    has_failed: false,
                };
                None
            }
            // The sync of the map is complete, or the map has no changes.
            Phase::SyncingData | Phase::SyncingMap => Some(CommitOutcome::Durable),
            Phase::WritingMap {
                in_flight,
                has_failed,
                ..
            } => {
                *in_flight = in_flight.saturating_sub(1);
                *has_failed |= !is_done;
                (*has_failed && *in_flight == 0).then_some(CommitOutcome::Failed)
            }
        };
        match ended {
            Some(CommitOutcome::Durable) => self.current = None,
            Some(CommitOutcome::Failed) => self.abandon(map),
            None => {}
        }
        ended
    }

    /// Ends the commit early. No step may be in progress.
    pub(crate) fn abandon(&mut self, map: &mut SectorMap) {
        if let Some(commit) = self.current.take() {
            // The next commit writes all pages again. This is harmless for pages that were written.
            map.mark_changed(commit.pages.iter().map(|(index, _)| *index));
        }
    }
}
