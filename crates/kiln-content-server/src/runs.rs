//! Lists of chunks that store consecutive chunks as a range.
//!
//! A VM can request millions of chunks with a short message. These lists need little memory for
//! such a request.

use std::collections::VecDeque;
use std::mem;
use std::ops::Range;

/// Numbers of chunks, in any order. Consecutive chunks use the memory of a single one.
#[derive(Debug, Default)]
pub(crate) struct Runs(VecDeque<Range<u64>>);

impl Runs {
    /// Appends a chunk.
    pub(crate) fn push(&mut self, chunk: u64) {
        let end = chunk.saturating_add(1);
        match self.0.back_mut() {
            Some(last) if last.end == chunk => last.end = end,
            _ => self.0.push_back(chunk..end),
        }
    }

    /// Removes the first chunk.
    pub(crate) fn pop(&mut self) -> Option<u64> {
        let first = self.0.front_mut()?;
        let chunk = first.next();
        if first.is_empty() {
            self.0.pop_front();
        }
        chunk
    }

    /// Returns the chunks in order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = u64> {
        self.0.iter().cloned().flatten()
    }

    /// Returns the number of ranges.
    #[cfg(test)]
    pub(crate) fn range_count(&self) -> usize {
        self.0.len()
    }
}

/// A list that contains each chunk at most once, so its size is limited. Numbers without a chunk
/// are ignored.
#[derive(Debug)]
pub(crate) struct UniqueRuns {
    /// The chunks.
    runs: Runs,
    /// Whether the list contains each chunk.
    contains: Vec<bool>,
}

impl UniqueRuns {
    /// Creates an empty list for the chunks up to this number.
    pub(crate) fn new(chunks: usize) -> Self {
        Self {
            runs: Runs::default(),
            contains: vec![false; chunks],
        }
    }

    /// Returns the record of a chunk, which is true if the list contains the chunk.
    fn contains(&mut self, chunk: u64) -> Option<&mut bool> {
        self.contains.get_mut(usize::try_from(chunk).ok()?)
    }

    /// Appends a chunk, unless the list contains it.
    pub(crate) fn push(&mut self, chunk: u64) {
        if let Some(contains @ false) = self.contains(chunk) {
            *contains = true;
            self.runs.push(chunk);
        }
    }

    /// Removes the first chunk.
    pub(crate) fn pop(&mut self) -> Option<u64> {
        let chunk = self.runs.pop()?;
        if let Some(contains) = self.contains(chunk) {
            *contains = false;
        }
        Some(chunk)
    }

    /// Removes all chunks, and returns them.
    pub(crate) fn take(&mut self) -> Runs {
        let runs = mem::take(&mut self.runs);
        for chunk in runs.iter() {
            if let Some(contains) = self.contains(chunk) {
                *contains = false;
            }
        }
        runs
    }
}

#[cfg(test)]
mod tests {
    use std::iter::from_fn;

    use super::*;

    #[test]
    fn consecutive_chunks_are_one_range() {
        const CHUNKS: u64 = 1 << 20;
        let mut runs = Runs::default();
        for chunk in (0..CHUNKS).chain([7, 8, 7]) {
            runs.push(chunk);
        }
        assert_eq!(runs.range_count(), 3);
        assert_eq!(runs.pop(), Some(0));
        assert!(runs.iter().eq((1..CHUNKS).chain([7, 8, 7])));
        assert!(from_fn(|| runs.pop()).eq((1..CHUNKS).chain([7, 8, 7])));
        assert_eq!(runs.range_count(), 0);
    }

    #[test]
    fn a_unique_list_contains_a_chunk_once() {
        let mut list = UniqueRuns::new(4);
        for chunk in [2, 3, 2, 0, 4] {
            list.push(chunk);
        }
        assert_eq!(list.pop(), Some(2));
        list.push(2);
        assert!(list.take().iter().eq([3, 0, 2]));
        list.push(3);
        assert!(from_fn(|| list.pop()).eq([3]));
    }
}
