//! Tests of overlays after simulated crashes of the host.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::os::unix::fs::FileExt;

use kiln_test_files::unlinked_file;
use proptest::prelude::*;

use super::received::ReceivedOverlay;
use super::tests::{COUNT, create, open};
use super::*;
use crate::SECTOR_SIZE;
use crate::layout::SECTORS_IN_PAGE;

/// An event of the simulated disk.
#[derive(Clone, Debug)]
enum Event {
    /// The guest writes to sectors, except those beyond the end of the disk.
    Write(Range<u64>),
    /// The disk grows by one map page.
    Grow,
    /// The guest requests a flush. Has no effect during a commit.
    Flush,
    /// All possible steps of the commit start, and the oldest one completes.
    Proceed,
    /// All possible steps of the commit start, and the oldest one fails.
    Fail,
}

/// Storage that preserves synced writes, and an arbitrary subset of the others.
struct CrashingStorage {
    /// The durable content.
    file: File,
    /// The sectors written since the last sync, as position and data.
    unsynced: Vec<(u64, Vec<u8>)>,
}

impl CrashingStorage {
    fn write(&mut self, position: u64, bytes: &[u8]) {
        let positions = (0..).map(|index| position + index * SECTOR_SIZE);
        for (position, sector) in positions.zip(bytes.chunks(512)) {
            self.unsynced.push((position, sector.to_vec()));
        }
    }

    fn sync(&mut self) {
        self.crash(&mut std::iter::repeat(true));
    }

    /// Simulates a crash. `is_kept` determines which unsynced writes survive.
    fn crash(&mut self, is_kept: &mut dyn Iterator<Item = bool>) {
        for (position, sector) in self.unsynced.drain(..) {
            if is_kept.next().unwrap() {
                self.file.write_all_at(&sector, position).unwrap();
            }
        }
    }
}

impl Storage for RefCell<&mut CrashingStorage> {
    fn write(&self, bytes: &[u8], position: u64) -> io::Result<()> {
        self.borrow_mut().write(position, bytes);
        Ok(())
    }

    fn sync(&self) -> io::Result<()> {
        self.borrow_mut().sync();
        Ok(())
    }
}

/// A disk on which each write fills its sectors with the number of the write. For each sector, the
/// model contains the valid numbers after a crash: the one at the last flush, and all later ones.
struct Model {
    overlay: Overlay,
    storage: CrashingStorage,
    steps: VecDeque<Step>,
    writes: u8,
    /// The contents of each sector since the last successful flush, oldest first.
    history: BTreeMap<u64, Vec<u8>>,
    /// The contents at the start of the active commit, where the history begins after it.
    committing: BTreeMap<u64, u8>,
    /// Whether a sync has failed. No later flush may succeed.
    has_failed_sync: bool,
}

impl Model {
    fn new(file: File) -> Self {
        let overlay = create(&file);
        Self {
            overlay,
            storage: CrashingStorage {
                file,
                unsynced: Vec::new(),
            },
            steps: VecDeque::new(),
            writes: 0,
            history: BTreeMap::new(),
            committing: BTreeMap::new(),
            has_failed_sync: false,
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::Write(sectors) => {
                self.writes += 1;
                let count = self.overlay.size().sector_count();
                let sectors = sectors.start.min(count)..sectors.end.min(count);
                for sector in sectors.clone() {
                    let position = position_in(&self.overlay, Place::Overlay, sector);
                    self.storage.write(position, &[self.writes; 512]);
                    // The base contains zeros.
                    let history = self.history.entry(sector).or_insert_with(|| vec![0]);
                    history.push(self.writes);
                }
                self.overlay.insert(sectors);
            }
            Event::Grow => {
                let size = self.overlay.size();
                let count = size.sector_count() + SECTORS_IN_PAGE;
                let layout = size.grown_layout(count).unwrap();
                // The length of the file may never become durable.
                size.adopt(&layout, &RefCell::new(&mut self.storage))
                    .unwrap();
            }
            Event::Flush if !self.overlay.committer.is_active() => {
                let begun = self.overlay.begin_commit();
                assert_eq!(begun.is_err(), self.has_failed_sync);
                if begun.is_err() {
                    return;
                }
                let newest =
                    |(sector, history): (&u64, &Vec<u8>)| (*sector, history[history.len() - 1]);
                self.committing = self.history.iter().map(newest).collect();
            }
            Event::Flush => {}
            Event::Proceed => self.proceed(StepOutcome::Done),
            Event::Fail => self.proceed(StepOutcome::Failed),
        }
    }

    /// Executes the next step of the commit, or a part of it if it fails.
    fn proceed(&mut self, outcome: StepOutcome) {
        let is_done = outcome == StepOutcome::Done;
        while let Some(step) = self.overlay.next_step() {
            self.steps.push_back(step);
        }
        match self.steps.pop_front() {
            None => return,
            Some(Step::Sync) if is_done => self.storage.sync(),
            // The kernel discards some of the data, and later syncs do not report it.
            Some(Step::Sync) => {
                self.has_failed_sync = true;
                self.storage.crash(&mut [true, false].into_iter().cycle());
            }
            Some(Step::WritePage { position, page }) => {
                let bytes = page.as_bytes();
                let written = if is_done {
                    bytes.len()
                } else {
                    bytes.len() / 2
                };
                self.storage.write(position, &bytes[..written]);
            }
        }
        if self.overlay.end_step(outcome) == Some(CommitOutcome::Durable) {
            for (sector, number) in std::mem::take(&mut self.committing) {
                let history = self.history.get_mut(&sector).unwrap();
                let position = history.iter().position(|other| *other == number).unwrap();
                history.drain(..position);
            }
        }
    }

    /// Returns the content of a sector after a crash.
    fn content(&self, overlay: &Overlay, sector: u64) -> u8 {
        let place = overlay.run(sector..sector + 1).place;
        let Some(position) = overlay.data_position(place, sector) else {
            return 0;
        };
        if place == Place::Base {
            return 0;
        }
        let mut content = [0; 512];
        self.storage
            .file
            .read_exact_at(&mut content, position)
            .unwrap();
        assert!(content.iter().all(|byte| *byte == content[0]));
        // A zero in the overlay means that the bit is durable but the data is not.
        assert_ne!(content[0], 0, "sector {sector} is lost");
        content[0]
    }
}

/// Returns the position of a sector that is in a file.
fn position_in(overlay: &Overlay, place: Place, sector: u64) -> u64 {
    overlay.data_position(place, sector).unwrap()
}

fn events() -> impl Strategy<Value = Event> {
    let start = prop_oneof![
        0..20_u64,
        SECTORS_IN_PAGE - 10..SECTORS_IN_PAGE + 10,
        COUNT - 10..COUNT + 10,
        COUNT + SECTORS_IN_PAGE - 10..COUNT + SECTORS_IN_PAGE + 10,
    ];
    let write = (start, 1..12_u64).prop_map(|(start, count)| Event::Write(start..start + count));
    prop_oneof![
        6 => write,
        1 => Just(Event::Grow),
        2 => Just(Event::Flush),
        10 => Just(Event::Proceed),
        1 => Just(Event::Fail),
    ]
}

proptest! {
    /// After a crash at any point, with any subset of the unsynced writes, each sector has its
    /// content from the last successful flush or from a later write. Steps of a flush can fail.
    #[test]
    fn a_crash_of_the_host_loses_nothing_that_was_flushed(
        events in prop::collection::vec(events(), 0..80),
        kept in prop::collection::vec(any::<bool>(), 64),
    ) {
        let file = unlinked_file(b"");
        let mut model = Model::new(file);
        for event in events {
            model.apply(event);
        }
        model.storage.crash(&mut kept.into_iter().cycle());
        let overlay = open(&model.storage.file).unwrap();
        for (sector, history) in &model.history {
            let content = model.content(&overlay, *sector);
            prop_assert!(history.contains(&content), "sector {sector}: {content} of {history:?}");
        }
    }
}

/// Storage of a host that crashes after a number of operations.
struct FailingStorage {
    storage: RefCell<CrashingStorage>,
    left: Cell<usize>,
}

impl FailingStorage {
    fn new(file: File, left: usize) -> Self {
        let storage = CrashingStorage {
            file,
            unsynced: Vec::new(),
        };
        Self {
            storage: RefCell::new(storage),
            left: Cell::new(left),
        }
    }

    fn count_down(&self) -> io::Result<()> {
        let left = self.left.get().checked_sub(1);
        self.left.set(left.ok_or(io::ErrorKind::BrokenPipe)?);
        Ok(())
    }
}

impl Storage for FailingStorage {
    fn write(&self, bytes: &[u8], position: u64) -> io::Result<()> {
        self.count_down()?;
        self.storage.borrow_mut().write(position, bytes);
        Ok(())
    }

    fn sync(&self) -> io::Result<()> {
        self.count_down()?;
        self.storage.borrow_mut().sync();
        Ok(())
    }
}

/// Writes sectors that are filled with one byte value.
fn fill(overlay: &mut Overlay, storage: &FailingStorage, sectors: Range<u64>, value: u8) {
    for sector in sectors.clone() {
        let mut storage = storage.storage.borrow_mut();
        let position = position_in(overlay, Place::Overlay, sector);
        storage.write(position, &[value; 512]);
    }
    overlay.insert(sectors);
}

proptest! {
    /// After a crash at any point of a freeze, all data flushed before the fork exists, and no bit
    /// is set without its data. After a completed flush of the child, all data exists.
    #[test]
    fn a_crash_after_a_fork_loses_nothing_that_was_flushed(
        flushed in ranges_of_layer(),
        unflushed in ranges_of_layer(),
        of_child in ranges_of_layer(),
        left in 0..16_usize,
        kept in prop::collection::vec(any::<bool>(), 64),
    ) {
        let [below_file, top_file] = [(); 2].map(|()| unlinked_file(b""));
        let below = FailingStorage::new(below_file.try_clone()?, usize::MAX);
        let mut parent = create(&below_file);
        fill(&mut parent, &below, flushed.clone(), 1);
        parent.commit_to(&below)?;
        fill(&mut parent, &below, unflushed.clone(), 2);

        // The host can crash from this point on.
        below.left.set(left);
        let is_begun = parent.size.write_header(&below, State::Freezing).is_ok();
        let layers = parent.to_layers()?;
        let mut child = Overlay::open(&top_file, COUNT, layers, WhenNew::Create)?;
        let top = FailingStorage::new(top_file.try_clone()?, 0);
        let mut is_flushed = false;
        if is_begun {
            fill(&mut child, &top, of_child.clone(), 3);
            let is_frozen = parent.freeze_in(&below).is_ok();
            top.left.set(below.left.get());
            // A child flushes only after the freeze is complete.
            is_flushed = is_frozen && child.commit_to(&top).is_ok();
        }
        let mut kept = kept.into_iter().cycle();
        below.storage.borrow_mut().crash(&mut kept);
        top.storage.borrow_mut().crash(&mut kept);

        Layers::end_interrupted_freeze(&below_file)?;
        let value = |file: &File, overlay: &Overlay, place: Place, sector: u64| {
            let mut byte = [0];
            file.read_exact_at(&mut byte, position_in(overlay, place, sector)).unwrap();
            byte[0]
        };
        let sectors = [&flushed, &unflushed, &of_child].map(Clone::clone).into_iter().flatten();
        let overlay = match Layers::open([&below_file], COUNT) {
            Ok(layers) => Overlay::open(&top_file, COUNT, layers, WhenNew::Create)?,
            // The freeze did not become durable, so the parent overlay is still writable.
            Err(OverlayError::NotFrozen) => {
                prop_assert!(!is_flushed);
                open(&below_file)?
            }
            Err(error) => return Err(TestCaseError::fail(error.to_string())),
        };
        for sector in sectors {
            let place = overlay.run(sector..sector + 1).place;
            let found = match place {
                Place::Base | Place::BeyondBase => 0,
                Place::Overlay if overlay.layers().count() == 1 => {
                    value(&top_file, &overlay, place, sector)
                }
                Place::Layer(_) | Place::Overlay => value(&below_file, &overlay, place, sector),
            };
            let mut possible = vec![0];
            for (range, number) in [(&flushed, 1), (&unflushed, 2), (&of_child, 3)] {
                if range.contains(&sector) {
                    if number == 1 || is_flushed {
                        possible.clear();
                    }
                    possible.push(number);
                }
            }
            prop_assert!(possible.contains(&found), "sector {sector}: {found}, not {possible:?}");
        }
    }
}

proptest! {
    /// After a crash at any point of the arrival of an overlay, the overlay is either refused, or
    /// it contains everything. A revoked overlay is always refused.
    #[test]
    fn a_crash_during_a_migration_leaves_no_partial_overlay(
        first in ranges_of_layer(),
        second in ranges_of_layer(),
        left in 0..10_usize,
        is_outdated in any::<bool>(),
        kept in prop::collection::vec(any::<bool>(), 64),
    ) {
        let file = unlinked_file(b"");
        let outline = create(&file).outline(0);
        let mut received = ReceivedOverlay::create(&file, &outline, Layers::none(COUNT))?;
        let storage = FailingStorage::new(file.try_clone()?, left);
        for (sectors, value) in [(&first, 1), (&second, 2)] {
            for sector in sectors.clone() {
                let position = received.data_position(sector);
                storage.storage.borrow_mut().write(position, &[value; 512]);
            }
            received.insert(sectors.clone());
        }
        let is_complete = received.complete_in(&storage).is_ok();
        let revoked = (is_complete && is_outdated).then(|| received.revoke_in(&storage).is_ok());
        storage.storage.borrow_mut().crash(&mut kept.into_iter().cycle());

        match open(&file) {
            Ok(overlay) => {
                prop_assert!(revoked != Some(true));
                for sector in first.clone().chain(second.clone()) {
                    let place = overlay.run(sector..sector + 1).place;
                    prop_assert_eq!(place, Place::Overlay);
                    let mut byte = [0];
                    file.read_exact_at(&mut byte, position_in(&overlay, place, sector))?;
                    prop_assert_eq!(byte[0], if second.contains(&sector) { 2 } else { 1 });
                }
            }
            Err(OverlayError::Incomplete) => prop_assert!(!is_complete || revoked.is_some()),
            Err(error) => return Err(TestCaseError::fail(error.to_string())),
        }
    }
}

proptest! {
    /// After a crash at any point of a merge, the new layer is either refused, or it contains
    /// everything.
    #[test]
    fn a_crash_during_a_merge_leaves_no_partial_layer(
        sectors in ranges_of_layer(),
        left in 0..8_usize,
        kept in prop::collection::vec(any::<bool>(), 64),
    ) {
        let [layer, file] = [(); 2].map(|()| unlinked_file(b""));
        create(&layer).finish_freeze(&layer)?;
        let layers = Layers::open([&layer], COUNT)?;
        // The crash can also remove this header, and then the file is no layer.
        let mut merged = Overlay::for_merged(&file, &layers)?;
        let storage = FailingStorage::new(file.try_clone()?, left);
        fill(&mut merged, &storage, sectors.clone(), 1);
        let is_complete = merged.freeze_in(&storage).is_ok();
        storage.storage.borrow_mut().crash(&mut kept.into_iter().cycle());

        match Layers::open([&file], COUNT) {
            Ok(layers) => {
                let overlay = Overlay::open(&unlinked_file(b""), COUNT, layers, WhenNew::Create)?;
                for sector in sectors {
                    let place = overlay.run(sector..sector + 1).place;
                    prop_assert_ne!(place, Place::Base);
                    let mut byte = [0];
                    file.read_exact_at(&mut byte, position_in(&overlay, place, sector))?;
                    prop_assert_eq!(byte, [1]);
                }
            }
            Err(OverlayError::Incomplete) => prop_assert!(!is_complete),
            Err(error) => return Err(TestCaseError::fail(error.to_string())),
        }
    }
}

fn ranges_of_layer() -> impl Strategy<Value = Range<u64>> {
    let start = prop_oneof![0..12_u64, SECTORS_IN_PAGE - 6..SECTORS_IN_PAGE + 6];
    (start, 0..9_u64).prop_map(|(start, count)| start..start + count)
}
