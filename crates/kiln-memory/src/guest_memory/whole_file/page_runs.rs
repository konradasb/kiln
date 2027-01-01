//! Runs of pages with content and of pages of zeros.
//!
//! A copy of the memory skips pages of zeros. The pages of a run are adjacent, so one system call
//! can transfer all of them.

use std::iter;
use std::ops::{ControlFlow, Range};

use super::PAGE;
use crate::guest_memory::{GuestMemory, Region};

/// Adjacent pages that all have content, or are all zeros.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PageRun<Position> {
    /// Pages with content.
    Content(Range<Position>),
    /// Pages of zeros.
    Zeros(Range<Position>),
}

impl GuestMemory {
    /// Passes the runs of pages at these positions of the whole-memory file to `visit`, with their
    /// positions. A run has at most 1 MiB. `goes_on` is called before each MiB with its size, and
    /// stops the operation by returning `false`.
    ///
    /// The guest may change the memory during this operation. A run is then only a hint.
    ///
    /// # Errors
    ///
    /// Fails if `visit` fails.
    pub fn visit_page_runs<E>(
        &self,
        parts: impl IntoIterator<Item = Range<u64>>,
        goes_on: impl FnMut(u64) -> bool,
        mut visit: impl FnMut(PageRun<u64>) -> Result<(), E>,
    ) -> Result<ControlFlow<()>, E> {
        self.for_each_piece(parts, goes_on, |part, piece| {
            part.region.page_runs(piece).try_for_each(|run| {
                visit(match run {
                    PageRun::Content(run) => PageRun::Content(part.positions_of(run)),
                    PageRun::Zeros(run) => PageRun::Zeros(part.positions_of(run)),
                })
            })
        })
    }
}

impl Region {
    /// Returns the runs of a page-aligned part of this region, in ascending order. The runs are as
    /// long as possible.
    pub(super) fn page_runs(&self, part: Range<usize>) -> impl Iterator<Item = PageRun<usize>> {
        let is_zero = move |page: &usize| self.mapping.is_zero(*page, PAGE) == Some(true);
        let end = part.end;
        let mut pages = part.step_by(PAGE).peekable();
        iter::from_fn(move || {
            let start = pages.next()?;
            let has_zeros = is_zero(&start);
            while pages.next_if(|page| is_zero(page) == has_zeros).is_some() {}
            let run = start..pages.peek().copied().unwrap_or(end);
            Some(if has_zeros {
                PageRun::Zeros(run)
            } else {
                PageRun::Content(run)
            })
        })
    }
}
