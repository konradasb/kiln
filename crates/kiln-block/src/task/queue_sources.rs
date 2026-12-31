//! The event sources that wake up the task of a queue.

use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use kiln_event::Event;
use kiln_event_loop::{Source, Sources, Token};
use kiln_virtio::ActiveQueue;

use super::QueueResources;
use crate::fetching::Fetching;
use crate::overlaid::Overlaid;

/// The driver has new requests.
const NOTIFICATION: Token = Token(0);

/// The kernel has completed requests.
pub(super) const COMPLETION: Token = Token(1);

/// The layer below the overlay is durable, or never will be.
const SETTLEMENT: Token = Token(2);

/// A snapshot has copied sectors that held writes of the only queue wait for.
const COPY_PROGRESS: Token = Token(3);

/// The task of another queue has ended a commit, or a write to a block that this queue waits for,
/// or a snapshot has copied sectors that held writes wait for.
const COMMIT: Token = Token(4);

/// A read from a disk server can continue.
const FETCHED: Token = Token(5);

/// The registrations of the event sources, which end with this value. They do not include the
/// completions of the kernel, whose source is registered with the ring.
pub(super) struct QueueSources {
    /// The driver has new requests.
    _notifications: Source<Arc<Event>>,
    /// The layer below the overlay is durable, or never will be.
    _settlement: Option<Source<OwnedFd>>,
    /// A snapshot has copied sectors that held writes of the only queue wait for.
    _copy_progress: Option<Source<Event>>,
    /// The task of another queue has ended a commit, or a write that this queue waits for, or a
    /// snapshot has copied sectors that held writes wait for.
    _commits: Option<Source<Arc<Event>>>,
    /// A read from a disk server can continue.
    _fetched: Option<Source<Arc<Event>>>,
}

impl QueueSources {
    /// Registers the sources that a queue with these resources has.
    pub(super) fn register(
        active: &ActiveQueue,
        resources: &QueueResources,
        sources: &Sources,
    ) -> io::Result<Self> {
        let overlaid = resources.overlaid.as_ref();
        let settlement = overlaid.map(Overlaid::settlement).transpose()?.flatten();
        let settlement = settlement
            .map(|below| sources.add(below, SETTLEMENT))
            .transpose()?;
        let copy_progress = overlaid.map(Overlaid::copy_progress).transpose()?.flatten();
        let copy_progress = copy_progress
            .map(|event| sources.add_event(event, COPY_PROGRESS))
            .transpose()?;
        // The overlay and the claims refer to the same event of the queue.
        let commits = overlaid.and_then(Overlaid::wakeup);
        let commits = commits.or_else(|| resources.claims.as_ref()?.wakeup());
        let commits = commits
            .map(|event| sources.add_event(event, COMMIT))
            .transpose()?;
        let fetched = resources.fetching.as_ref().map(Fetching::event);
        let fetched = fetched
            .map(|event| sources.add_event(event, FETCHED))
            .transpose()?;
        let notifications = sources.add_event(Arc::clone(&active.notifications), NOTIFICATION)?;
        Ok(Self {
            _notifications: notifications,
            _settlement: settlement,
            _copy_progress: copy_progress,
            _commits: commits,
            _fetched: fetched,
        })
    }
}
