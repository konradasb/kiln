//! Tests of overlays in files.

use std::os::unix::fs::FileExt;

use kiln_test_files::{TestDirectory, unlinked_file};

use super::*;
use crate::header::tests::first_version;
use crate::layout::SECTORS_IN_PAGE;
use crate::{HEADER_SIZE, MAX_LAYERS, MAX_STEPS, SECTOR_SIZE};

/// The disk size in the tests in sectors, which is slightly more than two map pages.
pub(super) const COUNT: u64 = 2 * SECTORS_IN_PAGE + 100;

pub(super) fn create(file: &File) -> Overlay {
    Overlay::open(file, COUNT, Layers::none(COUNT), WhenNew::Create).unwrap()
}

pub(super) fn open(file: &File) -> Result<Overlay, OverlayError> {
    Overlay::open(file, COUNT, Layers::none(COUNT), WhenNew::Refuse)
}

/// Returns consecutive layers of a disk, which may be above other layers.
fn part_of(files: &[Arc<File>]) -> Layers {
    let below = Layers::none_below(&files[0]).unwrap();
    let layers = files
        .iter()
        .try_fold(below, |layers, file| layers.with_next(file));
    layers.unwrap()
}

#[test]
fn an_overlay_has_what_was_committed() {
    let file = unlinked_file(b"");
    let mut overlay = create(&file);
    overlay.insert(5..9);
    overlay.insert(COUNT - 1..COUNT + 7);
    overlay.commit(&file).unwrap();
    // These sectors are not committed.
    overlay.insert(100..200);

    let overlay = open(&file).unwrap();
    let run = |place, end| Run { place, end };
    assert_eq!(overlay.run(0..20), run(Place::Base, 5));
    assert_eq!(overlay.run(5..20), run(Place::Overlay, 9));
    assert_eq!(overlay.run(6..7), run(Place::Overlay, 7));
    assert_eq!(overlay.run(9..COUNT), run(Place::Base, COUNT - 1));
    assert_eq!(overlay.run(COUNT - 1..COUNT), run(Place::Overlay, COUNT));
    assert_eq!(overlay.next_own(0..COUNT), Some(5..9));
    assert_eq!(overlay.next_own(6..8), Some(6..8));
    assert_eq!(overlay.next_own(9..COUNT), Some(COUNT - 1..COUNT));
    assert_eq!(overlay.next_own(9..COUNT - 1), None);
    // An empty file is a new overlay.
    file.set_len(0).unwrap();
    assert!(matches!(open(&file), Err(OverlayError::Empty)));
    let overlay = create(&file);
    assert_eq!(overlay.run(0..COUNT), run(Place::Base, COUNT));
}

#[test]
fn a_file_that_is_no_overlay_is_left_alone() {
    let refusal = |change: &dyn Fn(&File)| {
        let file = unlinked_file(b"");
        let mut overlay = create(&file);
        overlay.insert(0..1);
        overlay.commit(&file).unwrap();
        change(&file);
        let read = |file: &File| {
            let mut content = vec![0; 2 << 20];
            let count = file.read_at(&mut content, 0).unwrap();
            (content, count, file.metadata().unwrap().len())
        };
        let before = read(&file);
        let error = Overlay::open(&file, COUNT, Layers::none(COUNT), WhenNew::Create).unwrap_err();
        assert!(read(&file) == before, "{error}");
        error
    };
    let error = refusal(&|file| file.set_len(100).unwrap());
    assert!(matches!(error, OverlayError::NotAnOverlay), "{error}");
    // The file ends within the first page of the map.
    let error = refusal(&|file| file.set_len(Layout::page_position(0) + 100).unwrap());
    assert!(error.to_string().ends_with("truncated"), "{error}");
    let error = refusal(&|file| file.set_len(1 << 20).unwrap());
    assert!(matches!(error, OverlayError::Damaged { .. }), "{error}");
    let error = refusal(&|file| file.write_all_at(&[0; 4096], 0).unwrap());
    assert!(matches!(error, OverlayError::NotAnOverlay), "{error}");
    let last_page = Layout::page_position(2);
    let error = refusal(&|file| file.write_all_at(&[0x10], last_page + 12).unwrap());
    assert!(matches!(error, OverlayError::Damaged { .. }), "{error}");
    let error = refusal(&|file| {
        let header = first_version(7, 0, 1, 0);
        file.write_all_at(&header, 0).unwrap();
    });
    assert!(
        matches!(
            error,
            OverlayError::OtherDisk {
                overlay: 7,
                disk: COUNT
            }
        ),
        "{error}"
    );
}

/// The space after the map can be much larger than the map, and would otherwise need memory.
#[test]
fn the_first_sector_beyond_the_disk_ends_the_read_of_the_map() {
    let file = unlinked_file(b"");
    create(&file);
    let layout = read_header(&file).unwrap().check().unwrap().0;
    let after_map = layout.map_end();
    assert!(after_map < layout.data_start() - 4096);
    file.write_all_at(&[1], after_map).unwrap();
    // A read of the next page would fail with another error.
    file.set_len(after_map + 4096 + 1).unwrap();
    file.write_all_at(&[1], after_map + 4096).unwrap();
    let error = read_map(&file, &layout).unwrap_err();
    assert!(error.to_string().contains("beyond the end"), "{error}");
}

#[test]
fn an_overlay_that_nothing_was_committed_to_is_new() {
    let file = unlinked_file(b"");
    create(&file);
    // Simulate a crash before the header was durable.
    file.write_all_at(&[0; 4096], 0).unwrap();
    assert!(matches!(open(&file), Err(OverlayError::Empty)));
    create(&file);
    open(&file).unwrap();
}

#[test]
fn a_sync_that_fails_is_never_forgotten() {
    let file = unlinked_file(b"");
    let mut overlay = create(&file);
    overlay.insert(0..1);
    overlay.begin_commit().unwrap();
    assert!(matches!(overlay.next_step(), Some(Step::Sync)));
    assert!(overlay.next_step().is_none());
    let outcome = overlay.end_step(StepOutcome::Failed);
    assert_eq!(outcome, Some(CommitOutcome::Failed));
    assert!(!overlay.committer.is_active());
    assert_eq!(overlay.begin_commit(), Err(SyncFailed));
    overlay.commit(&file).unwrap_err();
}

#[test]
fn a_map_that_was_not_written_is_written_later() {
    let file = unlinked_file(b"");
    let mut overlay = create(&file);
    overlay.insert(0..1);
    overlay.insert(COUNT - 1..COUNT);
    overlay.begin_commit().unwrap();
    assert!(matches!(overlay.next_step(), Some(Step::Sync)));
    assert_eq!(overlay.end_step(StepOutcome::Done), None);
    for _ in 0..2 {
        assert!(matches!(overlay.next_step(), Some(Step::WritePage { .. })));
    }
    assert!(overlay.next_step().is_none());
    // Simulate a full disk.
    assert_eq!(overlay.end_step(StepOutcome::Failed), None);
    assert!(overlay.next_step().is_none());
    let outcome = overlay.end_step(StepOutcome::Done);
    assert_eq!(outcome, Some(CommitOutcome::Failed));
    // A later commit succeeds.
    overlay.commit(&file).unwrap();
    let overlay = open(&file).unwrap();
    assert_eq!(overlay.run(0..1).place, Place::Overlay);
    assert_eq!(overlay.run(COUNT - 1..COUNT).place, Place::Overlay);
}

#[test]
fn the_steps_of_a_commit_are_limited() {
    let file = unlinked_file(b"");
    let page_count = u64::from(MAX_STEPS) + 1;
    let sector_count = page_count * SECTORS_IN_PAGE;
    let layers = Layers::none(sector_count);
    let mut overlay = Overlay::open(&file, sector_count, layers, WhenNew::Create).unwrap();
    assert!(overlay.is_empty() && !overlay.has_changes());
    for page in 0..page_count {
        overlay.insert(page * SECTORS_IN_PAGE..page * SECTORS_IN_PAGE + 1);
    }
    assert!(!overlay.is_empty() && overlay.has_changes());
    overlay.begin_commit().unwrap();
    assert!(!overlay.has_changes());
    assert!(matches!(overlay.next_step(), Some(Step::Sync)));
    assert_eq!(overlay.end_step(StepOutcome::Done), None);
    for _ in 0..MAX_STEPS {
        assert!(matches!(overlay.next_step(), Some(Step::WritePage { .. })));
    }
    assert!(overlay.next_step().is_none());
    assert_eq!(overlay.end_step(StepOutcome::Done), None);
    assert!(matches!(overlay.next_step(), Some(Step::WritePage { .. })));
    assert!(overlay.next_step().is_none());
}

#[test]
fn a_commit_without_a_change_of_the_map_needs_one_sync() {
    let file = unlinked_file(b"");
    let mut overlay = create(&file);
    overlay.begin_commit().unwrap();
    assert!(matches!(overlay.next_step(), Some(Step::Sync)));
    let outcome = overlay.end_step(StepOutcome::Done);
    assert_eq!(outcome, Some(CommitOutcome::Durable));
}

#[test]
fn a_whole_commit_replaces_an_active_one() {
    let file = unlinked_file(b"");
    let mut overlay = create(&file);
    overlay.insert(0..1);
    overlay.begin_commit().unwrap();
    // The active commit does not include this sector.
    overlay.insert(COUNT - 1..COUNT);
    overlay.commit(&file).unwrap();
    let overlay = open(&file).unwrap();
    assert_eq!(overlay.run(0..1).place, Place::Overlay);
    assert_eq!(overlay.run(COUNT - 1..COUNT).place, Place::Overlay);
}

/// Creates an overlay with these sectors on top of layers, and freezes it.
fn frozen(file: &File, layers: Layers, sectors: Range<u64>) -> Layers {
    let mut overlay = Overlay::open(file, COUNT, layers, WhenNew::Create).unwrap();
    overlay.insert(sectors);
    overlay.begin_freeze(file).unwrap();
    overlay.finish_freeze(file).unwrap();
    overlay.to_layers().unwrap()
}

#[test]
fn layers_fit_together_or_are_refused() {
    let [first, second, top, other] = [(); 4].map(|()| unlinked_file(b""));
    let layers = frozen(&first, Layers::none(COUNT), 0..10);
    let layers = frozen(&second, layers, 5..15);
    let mut overlay = Overlay::open(&top, COUNT, layers, WhenNew::Create).unwrap();
    overlay.insert(7..8);
    overlay.commit(&top).unwrap();
    frozen(&other, Layers::none(COUNT), 0..10);

    let open_top = |files: &[&File]| {
        let layers = Layers::open(files.iter().copied(), COUNT)?;
        Overlay::open(&top, COUNT, layers, WhenNew::Refuse)
    };
    let overlay = open_top(&[&first, &second]).unwrap();
    let mut runs = Vec::new();
    while runs.last().is_none_or(|run: &Run| run.end < COUNT) {
        runs.push(overlay.run(runs.last().map_or(0, |run| run.end)..COUNT));
    }
    let expected = [
        (Place::Layer(0), 5),
        (Place::Layer(1), 7),
        (Place::Overlay, 8),
        (Place::Layer(1), 15),
        (Place::Base, COUNT),
    ];
    assert_eq!(runs, expected.map(|(place, end)| Run { place, end }));

    for files in [
        &[][..],
        &[&first],
        &[&second],
        &[&second, &first],
        &[&other, &second],
    ] {
        let error = open_top(files).unwrap_err();
        assert!(matches!(error, OverlayError::OtherLayers), "{error}");
    }
    // A layer cannot be opened for writing, and a writable overlay cannot be a layer.
    let error = open(&first).unwrap_err();
    assert!(matches!(error, OverlayError::Frozen), "{error}");
    let error = Layers::open([&first, &second, &top], COUNT).unwrap_err();
    assert!(matches!(error, OverlayError::NotFrozen), "{error}");
}

#[test]
fn the_highest_layers_can_be_merged_from_memory() {
    let [first, second, third, part, all] = [(); 5].map(|()| unlinked_file(b""));
    let layers = frozen(&first, Layers::none(COUNT), 0..10);
    let layers = frozen(&second, layers, 5..15);
    let layers = frozen(&third, layers, 20..25);
    // The map of a temporary overlay is only in memory.
    for file in [&second, &third] {
        file.set_len(0).unwrap();
    }
    let merge = |layers: &Layers, target: &File, sectors: &[Range<u64>]| {
        let mut merged = Overlay::for_merged(target, layers).unwrap();
        for sectors in sectors {
            merged.insert(sectors.clone());
        }
        merged.finish_freeze(target).unwrap();
    };
    let highest = layers.above_lowest(1);
    assert_eq!(highest.count(), 2);
    assert_eq!(highest.run(0..COUNT).place, Place::Base);
    assert_eq!(highest.run(5..COUNT).place, Place::Layer(0));
    merge(&highest, &part, &[5..15, 20..25]);
    let files = [first, part].map(Arc::new);
    let lowest_and_part = part_of(&files);
    merge(&lowest_and_part, &all, &[0..15, 20..25]);
    let replaced = layers.with_lowest_merged(3, &all).unwrap();
    assert_eq!((replaced.count(), replaced.id()), (1, layers.id()));
    // Without the lowest layer, the merged layer cannot replace all of them.
    let error = layers.with_lowest_merged(3, &files[1]).unwrap_err();
    assert!(matches!(error, OverlayError::OtherMergedLayers), "{error}");
    assert_eq!(layers.above_lowest(3).count(), 0);
}

#[test]
fn there_are_only_so_many_layers() {
    let mut layers = Layers::none(COUNT);
    for _ in 0..MAX_LAYERS {
        let file = unlinked_file(b"");
        layers = frozen(&file, layers, 0..1);
    }
    let file = unlinked_file(b"");
    let mut overlay = Overlay::open(&file, COUNT, layers.clone(), WhenNew::Create).unwrap();
    overlay.insert(1..2);
    let error = overlay.to_layers().unwrap_err();
    assert!(matches!(error, OverlayError::TooManyLayers), "{error}");
    overlay.commit(&file).unwrap();
    Overlay::open(&file, COUNT, layers, WhenNew::Refuse).unwrap();
}

#[test]
fn a_layer_can_be_read_without_its_data() {
    let [file, sparse] = [(); 2].map(|()| unlinked_file(b""));
    let layers = frozen(&file, Layers::none(COUNT), 3..10);
    let size = Layers::metadata_size(&file).unwrap();
    // The disk has slightly more than two map pages. The reserve for growth is not included.
    assert_eq!(size, 4 * HEADER_SIZE);
    let mut metadata = vec![0; usize::try_from(size).unwrap()];
    file.read_exact_at(&mut metadata, 0).unwrap();
    sparse.set_len(file.metadata().unwrap().len()).unwrap();
    sparse.write_all_at(&metadata, 0).unwrap();
    let opened = Layers::open([&sparse], COUNT).unwrap();
    assert_eq!(opened.id(), layers.id());
    assert_eq!(opened.run(3..COUNT), layers.run(3..COUNT));

    let error = Layers::metadata_size(&File::open("/dev/null").unwrap()).unwrap_err();
    assert!(!matches!(error, OverlayError::OtherLayers), "{error}");
}

#[test]
fn a_freeze_that_is_interrupted_can_be_ended() {
    let file = unlinked_file(b"");
    let mut overlay = create(&file);
    overlay.insert(0..1);
    overlay.commit(&file).unwrap();
    overlay.insert(1..2);
    assert!(!Layers::is_freezing(&file).unwrap());
    overlay.begin_freeze(&file).unwrap();
    assert!(Layers::is_freezing(&file).unwrap());
    let error = open(&file).unwrap_err();
    assert!(matches!(error, OverlayError::Frozen), "{error}");
    let error = Layers::open([&file], COUNT).unwrap_err();
    assert!(matches!(error, OverlayError::Freezing), "{error}");
    Layers::end_interrupted_freeze(&file).unwrap();
    assert!(!Layers::is_freezing(&file).unwrap());
    let layers = Layers::open([&file], COUNT).unwrap();
    assert_eq!(layers.run(0..COUNT).end, 1);

    // Overlays that are not being frozen remain unchanged.
    let file = unlinked_file(b"");
    create(&file).commit(&file).unwrap();
    Layers::end_interrupted_freeze(&file).unwrap();
    open(&file).unwrap();
}

#[test]
fn a_freeze_that_does_not_begin_leaves_the_overlay_writable() {
    let directory = TestDirectory::new("overlay");
    let path = directory.join("file");
    let file = File::create_new(&path).unwrap();
    let mut overlay = create(&file);
    overlay.insert(0..1);
    overlay.commit(&file).unwrap();
    let read_only = File::open(&path).unwrap();
    overlay.begin_freeze(&read_only).unwrap_err();
    overlay.insert(1..2);
    overlay.commit(&file).unwrap();
    assert_eq!(open(&file).unwrap().run(0..COUNT).end, 2);
}

#[test]
fn layers_are_only_replaced_by_the_same_content() {
    let [first, second, top, merged, other] = [(); 5].map(|()| unlinked_file(b""));
    let layers = frozen(&first, Layers::none(COUNT), 0..10);
    let layers = frozen(&second, layers, 5..15);
    let mut overlay = Overlay::open(&top, COUNT, layers.clone(), WhenNew::Create).unwrap();
    let mut target = Overlay::for_merged(&merged, &layers).unwrap();
    // The merge can end here, for example at a loss of power.
    let error = open(&merged).unwrap_err();
    assert!(matches!(error, OverlayError::Incomplete), "{error}");
    target.insert(0..15);
    target.finish_freeze(&merged).unwrap();
    let replaced = layers.with_lowest_merged(2, &merged).unwrap();
    assert_eq!(replaced.count(), 1);
    let lowest = Layers::open([&first], COUNT).unwrap();
    let error = overlay.replace_layers(lowest).unwrap_err();
    assert!(matches!(error, OverlayError::OtherLayers), "{error}");
    assert_eq!(overlay.layers().count(), 2);
    overlay.replace_layers(replaced).unwrap();
    assert_eq!(runs(&overlay)[0], (Place::Layer(0), 15));

    // The file contains more layers than it would replace, starts above another layer, has not
    // been completed, or is no overlay.
    let above = part_of(&[Arc::new(second)]);
    let mut target = Overlay::for_merged(&other, &above).unwrap();
    let refusal = |count, file: &File| layers.with_lowest_merged(count, file).unwrap_err();
    let error = refusal(1, &merged);
    assert!(matches!(error, OverlayError::OtherMergedLayers), "{error}");
    let error = refusal(2, &other);
    assert!(matches!(error, OverlayError::Incomplete), "{error}");
    target.finish_freeze(&other).unwrap();
    let error = refusal(2, &other);
    assert!(matches!(error, OverlayError::OtherMergedLayers), "{error}");
    other.set_len(100).unwrap();
    let error = refusal(2, &other);
    assert!(matches!(error, OverlayError::NotAnOverlay), "{error}");
    for count in [0, 3] {
        let error = refusal(count, &merged);
        assert!(matches!(error, OverlayError::NoLayers), "{error}");
    }
}

/// Returns all runs of an overlay.
fn runs(overlay: &Overlay) -> Vec<(Place, u64)> {
    let count = overlay.size().sector_count();
    let mut runs = Vec::new();
    let mut next = 0;
    while next < count {
        let run = overlay.run(next..count);
        runs.push((run.place, run.end));
        next = run.end;
    }
    runs
}

/// Extends the disk while a device has the overlay.
fn grow(overlay: &Overlay, file: &File, sector_count: u64) -> Result<(), OverlayError> {
    let size = overlay.size().clone();
    size.grow(sector_count, file)
}

#[test]
fn an_overlay_can_be_larger_than_its_base() {
    let file = unlinked_file(b"");
    let layers = Layers::none(COUNT);
    let mut overlay = Overlay::open(&file, 3 * COUNT, layers, WhenNew::Create).unwrap();
    let beyond = [(Place::Base, COUNT), (Place::BeyondBase, 3 * COUNT)];
    assert_eq!(runs(&overlay), beyond);
    assert_eq!(overlay.data_position(Place::Base, 3), Some(3 * 512));
    assert_eq!(overlay.data_position(Place::BeyondBase, COUNT), None);
    overlay.insert(2 * COUNT..4 * COUNT);
    overlay.commit(&file).unwrap();

    // The size of an existing overlay takes precedence over that of a new one.
    let mut overlay = open(&file).unwrap();
    let expected = [
        (Place::Base, COUNT),
        (Place::BeyondBase, 2 * COUNT),
        (Place::Overlay, 3 * COUNT),
    ];
    assert_eq!(runs(&overlay), expected);

    let position = overlay.data_position(Place::Overlay, 2 * COUNT);
    grow(&overlay, &file, 4 * COUNT).unwrap();
    overlay.insert(4 * COUNT - 1..5 * COUNT);
    overlay.commit(&file).unwrap();
    let overlay = open(&file).unwrap();
    assert_eq!(
        runs(&overlay)[2..],
        [
            (Place::Overlay, 3 * COUNT),
            (Place::BeyondBase, 4 * COUNT - 1),
            (Place::Overlay, 4 * COUNT),
        ]
    );
    assert_eq!(overlay.data_position(Place::Overlay, 2 * COUNT), position);

    let error = grow(&overlay, &file, 4 * COUNT - 1).unwrap_err();
    assert!(matches!(error, OverlayError::Shrinking), "{error}");
    let error = grow(&overlay, &file, 1 << 40).unwrap_err();
    assert!(matches!(error, OverlayError::NoRoom { .. }), "{error}");
    assert_eq!(overlay.size().sector_count(), 4 * COUNT);
    // Another base is still detected.
    let error = Overlay::open(&file, COUNT, Layers::none(COUNT + 1), WhenNew::Create);
    let error = error.unwrap_err();
    assert!(matches!(error, OverlayError::OtherDisk { .. }), "{error}");
}

#[test]
fn a_file_can_be_shorter_after_a_crash() {
    let file = unlinked_file(b"");
    let mut overlay = create(&file);
    overlay.insert(5..9);
    overlay.commit(&file).unwrap();
    grow(&overlay, &file, 2 * COUNT).unwrap();
    // The header became durable, but not the length of the file.
    let end = overlay.data_position(Place::Overlay, 9).unwrap();
    file.set_len(end - 1).unwrap();
    let error = open(&file).unwrap_err();
    assert!(error.to_string().ends_with("truncated"), "{error}");
    file.set_len(end).unwrap();
    let mut overlay = open(&file).unwrap();
    assert_eq!(overlay.size().sector_count(), 2 * COUNT);
    // The device punches a hole for zeros, which does not extend the file.
    overlay.insert(2 * COUNT - 8..2 * COUNT);
    overlay.commit(&file).unwrap();
    open(&file).unwrap();
}

#[test]
fn an_overlay_of_the_first_version_can_grow() {
    let file = unlinked_file(b"");
    file.set_len((1 << 20) + COUNT * SECTOR_SIZE).unwrap();
    file.write_all_at(&first_version(COUNT, 0, 7, 0), 0)
        .unwrap();
    file.write_all_at(&[0b10], Layout::page_position(0))
        .unwrap();
    let expected = [
        (Place::Base, 1),
        (Place::Overlay, 2),
        (Place::Base, COUNT),
        (Place::BeyondBase, 2 * COUNT),
    ];
    let overlay = open(&file).unwrap();
    assert_eq!(runs(&overlay), expected[..3]);
    assert_eq!(
        overlay.data_position(Place::Overlay, 1),
        Some((1 << 20) + 512)
    );
    grow(&overlay, &file, 2 * COUNT).unwrap();
    assert_eq!(runs(&open(&file).unwrap()), expected);
    // The map ends at the data, 1 MiB after the start of the file.
    let limit = 255 * SECTORS_IN_PAGE;
    grow(&overlay, &file, limit).unwrap();
    let error = grow(&overlay, &file, limit + 1).unwrap_err();
    let expected = format!("space for a disk of no more than {limit} sectors");
    assert!(error.to_string().ends_with(&expected), "{error}");
}

#[test]
fn a_layer_can_be_smaller_than_the_disk() {
    let [first, second, top, merged] = [(); 4].map(|()| unlinked_file(b""));
    let layers = frozen(&first, Layers::none(COUNT), 0..10);
    let mut overlay = Overlay::open(&second, 2 * COUNT, layers, WhenNew::Create).unwrap();
    overlay.insert(COUNT + 5..COUNT + 6);
    overlay.finish_freeze(&second).unwrap();
    let layers = overlay.to_layers().unwrap();
    assert_eq!(layers.sector_count(), 2 * COUNT);
    // A new overlay is never smaller than the layers below.
    let mut overlay = Overlay::open(&top, COUNT, layers, WhenNew::Create).unwrap();
    overlay.commit(&top).unwrap();
    let expected = [
        (Place::Layer(0), 10),
        (Place::Base, COUNT),
        (Place::BeyondBase, COUNT + 5),
        (Place::Layer(1), COUNT + 6),
        (Place::BeyondBase, 2 * COUNT),
    ];
    assert_eq!(runs(&overlay), expected);

    // The merged layer has the size of the highest one, and no reserve.
    let files = [first, second].map(Arc::new);
    let layers = part_of(&files);
    let mut target = Overlay::for_merged(&merged, &layers).unwrap();
    target.insert(0..10);
    target.insert(COUNT + 5..COUNT + 6);
    target.finish_freeze(&merged).unwrap();
    let layers = Layers::open([&merged], COUNT).unwrap();
    assert_eq!(layers.data_position(Place::Layer(0), 0), Some(1 << 20));
    let overlay = Overlay::open(&top, COUNT, layers, WhenNew::Refuse).unwrap();
    let places = runs(&overlay).into_iter().map(|(_, end)| end);
    assert!(places.eq(expected.map(|(_, end)| end)));

    // A manipulated overlay is smaller than its layers.
    top.write_all_at(&COUNT.to_le_bytes(), 16).unwrap();
    let layers = Layers::open([&merged], COUNT).unwrap();
    let error = Overlay::open(&top, COUNT, layers, WhenNew::Refuse).unwrap_err();
    assert!(matches!(error, OverlayError::Damaged { .. }), "{error}");
}
