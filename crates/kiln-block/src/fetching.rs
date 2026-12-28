//! The reads of a queue that wait for pieces from a disk server.

use std::mem;
use std::sync::Arc;

use kiln_served_image::{Outcome, ServedImage, Want};
use vmm_sys_util::eventfd::EventFd;

use crate::disk::Disk;
use crate::disk_ring::DiskFile;
use crate::request::Request;

/// The reads of a queue that wait for pieces from a disk server.
#[derive(Debug)]
pub(crate) struct Fetching {
    /// The files that disk servers write on demand: the base, or layers.
    images: Vec<(DiskFile, Arc<ServedImage>)>,
    /// The event that wakes the task of the queue when a read can continue.
    event: Arc<EventFd>,
    /// The waiting reads.
    waiting: Vec<(Request, Arc<Want>)>,
}

impl Fetching {
    /// Returns the state for a queue of this disk, without waiting reads.
    pub(crate) fn new(disk: &Disk, event: Arc<EventFd>) -> Self {
        let images = disk.servers();
        let images = images.map(|(file, image)| (file, Arc::clone(image)));
        Self {
            images: images.collect(),
            event,
            waiting: Vec::new(),
        }
    }

    /// Returns the event that wakes the task when a read can continue.
    pub(crate) fn event(&self) -> Arc<EventFd> {
        Arc::clone(&self.event)
    }

    /// Returns the request if its located part can be processed now. A read of missing pieces is
    /// kept instead.
    pub(crate) fn admit(&mut self, request: Request) -> Option<Request> {
        let Some((file, positions)) = request.read_positions() else {
            return Some(request);
        };
        let mut images = self.images.iter();
        match images.find(|(served, _)| *served == file) {
            Some((_, image)) if !image.is_ready(&positions) => {
                let want = image.want(&positions, &self.event);
                self.waiting.push((request, want));
                None
            }
            _ => Some(request),
        }
    }

    /// Takes the reads that no longer wait, with the results.
    pub(crate) fn take_ended(&mut self) -> Vec<(Request, Outcome)> {
        let mut ended = Vec::new();
        for (request, want) in mem::take(&mut self.waiting) {
            match want.outcome() {
                Some(outcome) => ended.push((request, outcome)),
                None => self.waiting.push((request, want)),
            }
        }
        ended
    }

    /// Drops the waiting reads, which are never completed.
    pub(crate) fn give_up(&mut self) {
        self.waiting.clear();
    }

    /// Returns whether no read waits.
    pub(crate) fn is_idle(&self) -> bool {
        self.waiting.is_empty()
    }
}
