//! The requests of a queue that wait until earlier writes are durable.
//!
//! The queues of a disk share each sync, for the commits of an overlay and for the flushes of a raw
//! disk. The task of one queue executes it, and the requests of the other queues wait here.

use std::mem;

use crate::request::{Request, Status};

/// The requests of a queue that complete when all earlier writes are durable.
#[derive(Debug, Default)]
pub(crate) struct DurableRequests {
    /// The requests that the current commit or sync completes.
    pub(crate) committing: Vec<Request>,
    /// Later requests. The current commit or sync may not include their data.
    pub(crate) waiting: Vec<Request>,
    /// The requests whose commit or sync has ended, with its result.
    pub(crate) ended: Vec<(Vec<Request>, Status)>,
}

impl DurableRequests {
    /// Returns whether there is no request.
    pub(crate) fn is_empty(&self) -> bool {
        self.committing.is_empty() && self.waiting.is_empty() && self.ended.is_empty()
    }

    /// Ends the current commit or sync with this result.
    pub(crate) fn end_commit(&mut self, status: Status) {
        if !self.committing.is_empty() {
            let requests = mem::take(&mut self.committing);
            self.ended.push((requests, status));
        }
    }

    /// Returns all requests.
    pub(crate) fn into_requests(self) -> Vec<Request> {
        let ended = self.ended.into_iter().flat_map(|(requests, _)| requests);
        let open = self.committing.into_iter().chain(self.waiting);
        open.chain(ended).collect()
    }
}
