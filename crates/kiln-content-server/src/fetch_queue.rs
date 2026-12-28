//! The order of fetches. Chunks that a guest waits for precede those to prefetch.

use std::collections::VecDeque;
use std::mem;

/// The state of a chunk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Progress {
    /// The chunk was not requested.
    Idle,
    /// A guest will probably access the chunk.
    Expected,
    /// A guest waits for the chunk.
    Wanted,
    /// The chunk is being fetched, or does not need to be fetched.
    Started,
}

/// The chunks to fetch, each at most once. Numbers without a chunk are ignored.
#[derive(Debug)]
pub(crate) struct FetchQueue {
    /// The state of each chunk.
    progress: Vec<Progress>,
    /// The chunks that a guest waits for, oldest first. A chunk is obsolete here if its state is
    /// different.
    wanted: VecDeque<u64>,
    /// The chunks to prefetch, in descending order of priority, with obsolete ones.
    expected: VecDeque<u64>,
}

impl FetchQueue {
    /// Creates an empty queue for this number of chunks.
    pub(crate) fn new(chunks: usize) -> Self {
        Self {
            progress: vec![Progress::Idle; chunks],
            wanted: VecDeque::new(),
            expected: VecDeque::new(),
        }
    }

    /// Returns the state of a chunk.
    fn progress(&mut self, chunk: u64) -> Option<&mut Progress> {
        self.progress.get_mut(usize::try_from(chunk).ok()?)
    }

    /// Appends a chunk that a guest waits for.
    pub(crate) fn want(&mut self, chunk: u64) {
        if let Some(progress @ (Progress::Idle | Progress::Expected)) = self.progress(chunk) {
            *progress = Progress::Wanted;
            self.wanted.push_back(chunk);
        }
    }

    /// Appends a chunk to prefetch.
    pub(crate) fn expect(&mut self, chunk: u64) {
        if let Some(progress @ Progress::Idle) = self.progress(chunk) {
            *progress = Progress::Expected;
            self.expected.push_back(chunk);
        }
    }

    /// Gives chunks to prefetch priority over earlier ones.
    pub(crate) fn prefer(&mut self, chunks: impl Iterator<Item = u64>) {
        let earlier = mem::take(&mut self.expected);
        for chunk in &earlier {
            if let Some(progress @ Progress::Expected) = self.progress(*chunk) {
                *progress = Progress::Idle;
            }
        }
        for chunk in chunks.chain(earlier) {
            self.expect(chunk);
        }
    }

    /// Marks a chunk that does not need to be fetched.
    pub(crate) fn skip(&mut self, chunk: u64) {
        if let Some(progress) = self.progress(chunk) {
            *progress = Progress::Started;
        }
    }

    /// Marks a chunk whose fetch has failed, so that it can be requested again.
    pub(crate) fn reset(&mut self, chunk: u64) {
        if let Some(progress) = self.progress(chunk) {
            *progress = Progress::Idle;
        }
    }

    /// Removes the next chunk that a guest waits for.
    pub(crate) fn next_wanted(&mut self) -> Option<u64> {
        while let Some(chunk) = self.wanted.pop_front() {
            if let Some(progress @ Progress::Wanted) = self.progress(chunk) {
                *progress = Progress::Started;
                return Some(chunk);
            }
        }
        None
    }

    /// Removes the next chunk to prefetch.
    pub(crate) fn next_expected(&mut self) -> Option<u64> {
        while let Some(chunk) = self.expected.pop_front() {
            if let Some(progress @ Progress::Expected) = self.progress(chunk) {
                *progress = Progress::Started;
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
