//! Random histories of a family of VMs, compared with a simple model.
//!
//! The model is a byte value for each page and each sector. Every snapshot in a history must either
//! contain exactly the values at the time when it was taken, or report a missing ancestor.

use proptest::prelude::*;

use super::test_disk::{SECTORS, TestDisk, Values, contents_of};
use super::*;

/// An event. A number of a snapshot selects one of the existing ones.
#[derive(Clone, Copy, Debug)]
enum Happening {
    /// The guest fills a page with a byte value.
    WritePage(usize, u8),
    /// The guest fills a sector with a byte value.
    WriteSector(usize, u8),
    /// The VM is saved in a full snapshot.
    SaveAll,
    /// The VM is saved in an incremental snapshot, if it has an earlier one.
    SaveChanges,
    /// The VM is forked, and a child without listed layers replaces it.
    Fork,
    /// A VM that is restored from a snapshot replaces the current one.
    Restore(prop::sample::Index),
    /// A snapshot is merged with its ancestors and replaced. If the second number selects an
    /// ancestor, the merged snapshot contains only the changes since then.
    Merge(prop::sample::Index, prop::sample::Index),
    /// A snapshot is removed.
    Remove(prop::sample::Index),
}

fn happenings() -> impl Strategy<Value = Vec<Happening>> {
    let index = any::<prop::sample::Index>;
    // A page of zeros is a hole.
    let value = 0..=u8::MAX;
    let happening = prop_oneof![
        5 => (0..PAGES, value.clone()).prop_map(|(page, value)| Happening::WritePage(page, value)),
        5 => (0..SECTORS, value).prop_map(|(sector, value)| Happening::WriteSector(sector, value)),
        1 => Just(Happening::SaveAll),
        5 => Just(Happening::SaveChanges),
        1 => Just(Happening::Fork),
        2 => index().prop_map(Happening::Restore),
        2 => (index(), index()).prop_map(|(snapshot, since)| Happening::Merge(snapshot, since)),
        1 => index().prop_map(Happening::Remove),
    ];
    prop::collection::vec(happening, 1..60)
}

/// A snapshot in the history.
#[derive(Clone, Copy, Debug)]
struct Saved {
    /// The number, from which the ID and the path follow.
    number: u8,
    /// The number of the parent.
    parent: Option<u8>,
    /// The expected contents.
    values: Values,
}

/// A VM and the snapshots of its family.
struct History {
    /// The directories of the snapshots.
    files: Snapshots,
    /// The existing snapshots.
    saved: Vec<Saved>,
    /// The number of the next snapshot.
    next: u8,
    /// The expected contents of the current VM.
    values: Values,
    /// The pages that were written since the last snapshot.
    changed: [bool; PAGES],
    /// The number of the last snapshot, or of the one from which the VM was restored.
    last: Option<u8>,
    /// The disk.
    disk: TestDisk,
}

impl History {
    fn new() -> Self {
        Self {
            files: Snapshots::new("histories"),
            saved: Vec::new(),
            next: 1,
            values: Values::default(),
            changed: [false; PAGES],
            last: None,
            disk: TestDisk::on_top(Vec::new()),
        }
    }

    fn apply(&mut self, happening: Happening) {
        match happening {
            Happening::WritePage(page, value) => {
                self.values.pages[page] = value;
                self.changed[page] = true;
            }
            Happening::WriteSector(sector, value) => {
                self.values.sectors[sector] = value;
                self.disk.write(sector, value);
            }
            Happening::SaveAll => self.save(None),
            Happening::SaveChanges => self.save(self.last),
            Happening::Fork => self.disk.fork(),
            Happening::Restore(index) => self.restore(index),
            Happening::Merge(index, since) => self.merge(index, since),
            Happening::Remove(index) => {
                if let Some(saved) = self.select(index) {
                    self.remove(saved.number);
                }
            }
        }
    }

    fn select(&self, index: prop::sample::Index) -> Option<Saved> {
        (!self.saved.is_empty()).then(|| *index.get(&self.saved))
    }

    /// Returns the path of a snapshot.
    fn path(&self, number: u8) -> PathBuf {
        self.files.path(&number.to_string())
    }

    fn save(&mut self, parent: Option<u8>) {
        let number = self.next;
        let pages = array::from_fn(|page| {
            let is_saved = parent.is_none() || self.changed[page];
            is_saved.then_some(self.values.pages[page])
        });
        self.disk.save_in(&self.files, number, parent, pages);
        self.changed = [false; PAGES];
        self.last = Some(number);
        self.saved.push(Saved {
            number,
            parent,
            values: self.values,
        });
        self.next += 1;
    }

    /// Returns the numbers of the ancestors of a snapshot, from the newest to the oldest, until one
    /// is missing. Returns also whether none is.
    fn ancestors(&self, saved: Saved) -> (Vec<u8>, bool) {
        let mut ancestors = Vec::new();
        let mut parent = saved.parent;
        while let Some(number) = parent {
            let Some(found) = self.saved.iter().find(|saved| saved.number == number) else {
                return (ancestors, false);
            };
            ancestors.push(number);
            parent = found.parent;
        }
        (ancestors, true)
    }

    /// Returns the paths of all snapshots, which contain the possible ancestors of each.
    fn all_paths(&self) -> Vec<PathBuf> {
        let saved = self.saved.iter();
        saved.map(|saved| self.path(saved.number)).collect()
    }

    /// Reads a snapshot like a restore, and returns its contents and its disk.
    fn read(&self, saved: Saved) -> Result<(Values, TestDisk), SnapshotMergeError> {
        contents_of(&self.path(saved.number), &self.all_paths())
    }

    fn restore(&mut self, index: prop::sample::Index) {
        let Some(saved) = self.select(index) else {
            return;
        };
        let Ok((_, disk)) = self.read(saved) else {
            return;
        };
        self.values = saved.values;
        self.changed = [false; PAGES];
        self.last = Some(saved.number);
        self.disk = disk;
        self.disk.overlay.count_changes_since_restore(0);
    }

    fn merge(&mut self, index: prop::sample::Index, since: prop::sample::Index) {
        let Some(saved) = self.select(index) else {
            return;
        };
        let (ancestors, is_complete) = self.ancestors(saved);
        let choices: Vec<_> = ancestors.into_iter().map(Some).chain([None]).collect();
        let since = *since.get(&choices);
        let path = self.path(saved.number);
        let merged = self.files.path("merged");
        let result = merge_snapshots(&path, &self.all_paths(), since.map(id), &merged, || true);
        assert_eq!(result.is_ok(), is_complete || since.is_some(), "{result:?}");
        if result.is_err() {
            return;
        }
        fs::remove_dir_all(&path).unwrap();
        fs::rename(&merged, &path).unwrap();
        let mut all = self.saved.iter_mut();
        let replaced = all.find(|other| other.number == saved.number);
        replaced.unwrap().parent = since;
    }

    fn remove(&mut self, number: u8) {
        fs::remove_dir_all(self.path(number)).unwrap();
        self.saved.retain(|saved| saved.number != number);
    }

    /// Compares all snapshots with the model.
    fn check(&self) {
        for saved in &self.saved {
            let (_, is_complete) = self.ancestors(*saved);
            match self.read(*saved) {
                Ok((values, _)) => {
                    assert!(is_complete, "{saved:?}");
                    assert_eq!(values, saved.values, "{saved:?}");
                }
                Err(error) => {
                    assert!(!is_complete, "{saved:?}: {error}");
                    let code = error.code();
                    assert_eq!(code, ErrorCode::SnapshotParentMissing, "{error}");
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn a_snapshot_contains_the_saved_values_or_reports_a_missing_ancestor(
        happenings in happenings(),
    ) {
        let mut history = History::new();
        for happening in happenings {
            history.apply(happening);
            // A later event cannot repair a snapshot, so the snapshots are only read at the end.
            prop_assert_eq!(history.disk.sectors(), history.values.sectors);
        }
        history.check();
    }
}
