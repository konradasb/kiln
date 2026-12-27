//! The sectors of an overlay that a snapshot has not copied yet.
//!
//! The guest runs while a snapshot copies its disks. A write to one of these sectors would replace
//! data that belongs in the snapshot, so the write is held until the sector is copied. Such sectors
//! are urgent, and are copied before all others.

use std::ops::Range;

use crate::sector_map::SectorMap;

/// The sectors that are left to copy, and those of them that a write waits for.
#[derive(Debug)]
pub struct UncopiedSectors {
    /// All sectors that are left.
    remaining: SectorMap,
    /// The sectors that a write waits for. All of them are in `remaining` too.
    urgent: SectorMap,
}

impl UncopiedSectors {
    /// Returns a copy that has not begun.
    pub(super) fn new(remaining: SectorMap) -> Self {
        Self {
            remaining,
            urgent: SectorMap::default(),
        }
    }

    /// Returns whether a write to these sectors has to wait. If so, the uncopied ones among them
    /// become urgent.
    pub fn hold(&mut self, sectors: Range<u64>) -> bool {
        let mut is_held = false;
        let mut next = sectors.start;
        while next < sectors.end {
            let stretch = self.remaining.stretch(next..sectors.end);
            if stretch.is_present {
                self.urgent.insert(next..stretch.end);
                is_held = true;
            }
            next = stretch.end;
        }
        is_held
    }

    /// Returns the next urgent sectors in a row, but no more than this many.
    #[must_use]
    pub fn next_urgent(&self, max_count: u64) -> Option<Range<u64>> {
        first_run(&self.urgent, max_count)
    }

    /// Returns the next sectors in a row, but no more than this many.
    #[must_use]
    pub fn next(&self, max_count: u64) -> Option<Range<u64>> {
        first_run(&self.remaining, max_count)
    }

    /// Records that these sectors are copied. The guest can overwrite them from now on.
    pub fn remove(&mut self, sectors: Range<u64>) {
        self.urgent.remove(sectors.clone());
        self.remaining.remove(sectors);
    }

    /// Records that no more sectors will be copied, because the snapshot failed or was cancelled.
    pub fn clear(&mut self) {
        self.remaining = SectorMap::default();
        self.urgent = SectorMap::default();
    }

    /// Returns whether all sectors are copied.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.remaining.is_empty()
    }
}

/// Returns the first sectors in a row of a map, but no more than this many.
fn first_run(map: &SectorMap, max_count: u64) -> Option<Range<u64>> {
    let run = map.next_run(0)?;
    Some(run.start..run.end.min(run.start.saturating_add(max_count)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a copy with sectors 10 to 19 and 100 to 199.
    fn uncopied() -> UncopiedSectors {
        let mut sectors = SectorMap::default();
        sectors.insert(10..20);
        sectors.insert(100..200);
        UncopiedSectors::new(sectors)
    }

    #[test]
    fn a_write_waits_only_for_uncopied_sectors() {
        let mut uncopied = uncopied();
        assert!(!uncopied.hold(0..10));
        assert!(!uncopied.hold(20..100));
        assert_eq!(uncopied.next_urgent(64), None);
        assert_eq!(uncopied.next(64), Some(10..20));

        assert!(uncopied.hold(90..110));
        assert_eq!(uncopied.next_urgent(4), Some(100..104));
        uncopied.remove(100..104);
        assert_eq!(uncopied.next_urgent(64), Some(104..110));
        assert!(uncopied.hold(90..110));
        uncopied.remove(104..110);
        assert_eq!(uncopied.next_urgent(64), None);
        assert!(!uncopied.hold(90..110));
        assert!(uncopied.hold(90..111));
    }

    #[test]
    fn a_copy_ends_with_the_last_sector_or_early() {
        let mut copied = uncopied();
        let mut order = Vec::new();
        while let Some(sectors) = copied.next(64) {
            copied.remove(sectors.clone());
            order.push(sectors);
        }
        assert_eq!(order, [10..20, 100..164, 164..200]);
        assert!(copied.is_empty());

        let mut given_up = uncopied();
        assert!(given_up.hold(0..200));
        given_up.clear();
        assert!(given_up.is_empty() && !given_up.hold(0..200));
        assert_eq!(given_up.next_urgent(64), None);
    }
}
