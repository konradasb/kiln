//! The order of fetches. Chunks that a guest waits for precede those to prefetch.

use crate::runs::UniqueRuns;

/// The chunks to fetch. Numbers without a chunk are ignored.
#[derive(Debug)]
pub(crate) struct FetchQueue {
    /// Whether each chunk is being fetched, or does not need to be fetched.
    has_started: Vec<bool>,
    /// The chunks that a guest waits for, oldest first. Started chunks are obsolete here.
    wanted: UniqueRuns,
    /// The chunks to prefetch, in descending order of priority, with obsolete ones.
    expected: UniqueRuns,
}

impl FetchQueue {
    /// Creates an empty queue for this number of chunks.
    pub(crate) fn new(chunks: usize) -> Self {
        Self {
            has_started: vec![false; chunks],
            wanted: UniqueRuns::new(chunks),
            expected: UniqueRuns::new(chunks),
        }
    }

    /// Returns the record of a chunk, which is true after its start.
    fn started_mut(&mut self, chunk: u64) -> Option<&mut bool> {
        self.has_started.get_mut(usize::try_from(chunk).ok()?)
    }

    /// Appends a chunk that a guest waits for.
    pub(crate) fn want(&mut self, chunk: u64) {
        if let Some(false) = self.started_mut(chunk) {
            self.wanted.push(chunk);
        }
    }

    /// Appends a chunk to prefetch.
    pub(crate) fn expect(&mut self, chunk: u64) {
        if let Some(false) = self.started_mut(chunk) {
            self.expected.push(chunk);
        }
    }

    /// Gives chunks to prefetch priority over earlier ones.
    pub(crate) fn prefer(&mut self, chunks: impl Iterator<Item = u64>) {
        let earlier = self.expected.take();
        for chunk in chunks.chain(earlier.iter()) {
            self.expect(chunk);
        }
    }

    /// Marks a chunk that does not need to be fetched.
    pub(crate) fn skip(&mut self, chunk: u64) {
        self.start(chunk);
    }

    /// Marks a chunk that is being fetched. Returns whether this fetch is needed.
    fn start(&mut self, chunk: u64) -> bool {
        let Some(has_started @ false) = self.started_mut(chunk) else {
            return false;
        };
        *has_started = true;
        true
    }

    /// Marks a chunk whose fetch has failed, so that it can be requested again.
    pub(crate) fn reset(&mut self, chunk: u64) {
        if let Some(has_started) = self.started_mut(chunk) {
            *has_started = false;
        }
    }

    /// Removes the next chunk that a guest waits for.
    pub(crate) fn next_wanted(&mut self) -> Option<u64> {
        while let Some(chunk) = self.wanted.pop() {
            if self.start(chunk) {
                return Some(chunk);
            }
        }
        None
    }

    /// Removes the next chunk to prefetch.
    pub(crate) fn next_expected(&mut self) -> Option<u64> {
        while let Some(chunk) = self.expected.pop() {
            if self.start(chunk) {
                return Some(chunk);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::iter::from_fn;

    use super::*;

    #[test]
    fn wanted_chunks_precede_expected_ones() {
        let mut queue = FetchQueue::new(8);
        for chunk in [5, 6, 7] {
            queue.expect(chunk);
        }
        queue.want(2);
        queue.want(6);
        queue.want(2);
        queue.want(8);
        queue.prefer([1, 7, 2].into_iter());
        queue.skip(5);
        let wanted: Vec<_> = from_fn(|| queue.next_wanted()).collect();
        assert_eq!(wanted, [2, 6]);
        let expected: Vec<_> = from_fn(|| queue.next_expected()).collect();
        assert_eq!(expected, [1, 7]);
        queue.want(1);
        assert_eq!(queue.next_wanted(), None);
        queue.reset(1);
        queue.want(1);
        assert_eq!(queue.next_wanted(), Some(1));
    }
}
