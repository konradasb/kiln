//! Tests of disk layers in snapshots.

use std::collections::BTreeSet;
use std::os::unix::fs::FileExt;

use proptest::prelude::*;

use super::super::tests::{COUNT, Scratch, create};
use super::*;
use crate::{Layers, Piece, Place, SECTOR_SIZE, WhenNew};

/// Fills a sector with one byte value, like a guest write.
fn write(overlay: &mut Overlay, file: &File, sector: u64, value: u8) {
    let size = usize::try_from(SECTOR_SIZE).unwrap();
    let data = vec![value; size];
    let position = overlay.data_position(Place::Overlay, sector).unwrap();
    file.write_all_at(&data, position).unwrap();
    overlay.insert(sector..sector + 1);
}

/// Returns the first byte of a sector, or 0 if it is in the base.
fn read(overlay: &Overlay, file: &File, layers: &[File], sector: u64) -> u8 {
    let place = overlay.run(sector..sector + 1).place;
    let file = match place {
        Place::Base | Place::BeyondBase => return 0,
        Place::Layer(number) => &layers[number],
        Place::Overlay => file,
    };
    let mut byte = [0];
    let position = overlay.data_position(place, sector).unwrap();
    file.read_exact_at(&mut byte, position).unwrap();
    byte[0]
}

/// Copies the layer of a snapshot to a new file.
fn save(layer: &SnapshotLayer, own: &File, layers: &[File]) -> (Scratch, File) {
    let (scratch, file) = Scratch::new();
    let (mut next, mut count) = (0, 0);
    while let Some(piece) = layer.contents().next_piece(next) {
        count += piece.sectors.end - piece.sectors.start;
        let from = match piece.place {
            Place::Base | Place::BeyondBase => panic!("{piece:?} is in no overlay"),
            Place::Layer(number) => &layers[number],
            Place::Overlay => own,
        };
        for sector in piece.sectors.clone() {
            let position = layer
                .contents()
                .source_position(piece.place, sector)
                .unwrap();
            let mut data = [0; 512];
            from.read_exact_at(&mut data, position).unwrap();
            file.write_all_at(&data, layer.data_position(sector))
                .unwrap();
        }
        next = piece.sectors.end;
    }
    assert_eq!(layer.sector_count(), count);
    layer.complete(&file).unwrap();
    (scratch, file)
}

/// Creates a new overlay on top of these layers.
fn on_top<'file>(layers: impl IntoIterator<Item = &'file File>) -> (Scratch, File, Overlay) {
    let layers = Layers::open(layers, COUNT).unwrap();
    let (scratch, file) = Scratch::new();
    let overlay = Overlay::open(&file, COUNT, layers, WhenNew::Create).unwrap();
    (scratch, file, overlay)
}

#[test]
fn a_snapshot_has_what_was_written_since_the_last() {
    let (_own, file) = Scratch::new();
    let mut overlay = create(&file);
    write(&mut overlay, &file, 1, 0xaa);
    write(&mut overlay, &file, COUNT - 1, 0xaa);
    // Without a previous snapshot, the layer is always full.
    let first = overlay
        .snapshot_layer(0, SnapshotBasis::LastSnapshot)
        .unwrap();
    assert_eq!(first.part(), SavedPart::Full);
    let (_first, first_file) = save(&first, &file, &[]);

    // The change tracking starts only after the first snapshot.
    write(&mut overlay, &file, 2, 0xbb);
    overlay.set_changes(Some(first.changes_afterwards()));
    let nothing = overlay
        .snapshot_layer(0, SnapshotBasis::LastSnapshot)
        .unwrap();
    assert_eq!(nothing.part(), SavedPart::Nothing);
    assert_eq!(nothing.contents().next_piece(0), None);
    overlay.set_changes(Some(nothing.changes_afterwards()));

    // Overwritten sectors count as changes too.
    write(&mut overlay, &file, 1, 0xcc);
    overlay.note_failed_write(COUNT - 2..COUNT + 5);
    let second = overlay
        .snapshot_layer(0, SnapshotBasis::LastSnapshot)
        .unwrap();
    assert_eq!(second.part(), SavedPart::Changes);
    let piece = |sectors| Piece {
        sectors,
        place: Place::Overlay,
    };
    assert_eq!(second.contents().next_piece(0), Some(piece(1..2)));
    assert_eq!(
        second.contents().next_piece(2),
        Some(piece(COUNT - 1..COUNT))
    );
    assert_eq!(second.contents().next_piece(COUNT), None);
    let (_second, second_file) = save(&second, &file, &[]);

    let files = [first_file, second_file];
    let (_top, top, restored) = on_top(&files);
    let content = [0, 1, 2, COUNT - 1].map(|sector| read(&restored, &top, &files, sector));
    assert_eq!(content, [0, 0xcc, 0, 0xaa]);
    // The second layer is invalid without the first.
    let alone = Layers::open([&files[1]], COUNT);
    assert!(matches!(alone, Err(OverlayError::OtherLayers)));
}

#[test]
fn a_chain_begins_anew_before_no_disk_could_have_it() {
    let (_own, file) = Scratch::new();
    let mut overlay = create(&file);
    let mut parts = Vec::new();
    for value in 0..=u8::try_from(MAX_CHAIN).unwrap() {
        write(&mut overlay, &file, value.into(), value);
        let layer = overlay
            .snapshot_layer(0, SnapshotBasis::LastSnapshot)
            .unwrap();
        parts.push(layer.part());
        overlay.set_changes(Some(layer.changes_afterwards()));
    }
    let mut expected = vec![SavedPart::Changes; MAX_CHAIN + 1];
    (expected[0], expected[MAX_CHAIN]) = (SavedPart::Full, SavedPart::Full);
    assert_eq!(parts, expected);
    let refused = overlay.snapshot_layer(MAX_LAYERS, SnapshotBasis::ListedLayers);
    assert!(matches!(refused, Err(OverlayError::TooManyLayers)));
}

#[test]
fn a_chain_begins_anew_with_other_listed_layers() {
    let (_lower, lower_file) = Scratch::new();
    let mut lower = create(&lower_file);
    write(&mut lower, &lower_file, 1, 0xaa);
    let saved = lower
        .snapshot_layer(0, SnapshotBasis::ListedLayers)
        .unwrap();
    lower.set_changes(Some(saved.changes_afterwards()));
    write(&mut lower, &lower_file, 2, 0xaa);
    // Fork the VM. Its spec lists the frozen overlay.
    lower.finish_freeze(&lower_file).unwrap();
    let layers = [lower_file];
    let (_upper, upper_file, mut upper) = on_top(&layers);
    upper.set_changes(lower.changes().cloned());
    write(&mut upper, &upper_file, 3, 0xbb);
    let part_with = |listed_count| {
        let layer = upper.snapshot_layer(listed_count, SnapshotBasis::LastSnapshot);
        layer.unwrap().part()
    };
    assert_eq!(part_with(1), SavedPart::Full);
    // If the spec does not list the frozen overlay, the chain continues.
    assert_eq!(part_with(0), SavedPart::Changes);

    // The snapshot layer contains only sectors above the listed layers.
    let layer = upper
        .snapshot_layer(1, SnapshotBasis::LastSnapshot)
        .unwrap();
    let (_saved, saved) = save(&layer, &upper_file, &layers);
    let [lower_file] = layers;
    let files = [lower_file, saved];
    let (_top, top, mut restored) = on_top(&files);
    let content = [1, 2, 3].map(|sector| read(&restored, &top, &files, sector));
    assert_eq!(content, [0xaa, 0xaa, 0xbb]);
    // If the spec lists all layers after a restore, no chain exists.
    restored.count_changes_since_restore(2);
    let layer = restored.snapshot_layer(2, SnapshotBasis::LastSnapshot);
    assert_eq!(layer.unwrap().part(), SavedPart::Full);
    restored.count_changes_since_restore(1);
    let layer = restored.snapshot_layer(1, SnapshotBasis::LastSnapshot);
    assert_eq!(layer.unwrap().part(), SavedPart::Nothing);
}

/// An event of the simulated disk.
#[derive(Clone, Copy, Debug)]
enum Happening {
    /// The guest fills a sector with a byte value.
    Write(u64, u8),
    /// The disk is saved in a snapshot with this basis.
    Save(SnapshotBasis),
    /// The VM is forked, and its spec does not list the frozen overlay.
    Fork,
    /// The disk grows.
    Grow,
}

fn happenings() -> impl Strategy<Value = Vec<Happening>> {
    let sector = prop_oneof![0..4_u64, COUNT - 3..COUNT + 3];
    let happening = prop_oneof![
        6 => (sector, 1..=u8::MAX).prop_map(|(sector, value)| Happening::Write(sector, value)),
        3 => Just(Happening::Save(SnapshotBasis::LastSnapshot)),
        1 => Just(Happening::Save(SnapshotBasis::ListedLayers)),
        1 => Just(Happening::Fork),
        1 => Just(Happening::Grow),
    ];
    prop::collection::vec(happening, 1..40)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// After arbitrary events, a chain of layers contains the disk at the time of the snapshot.
    #[test]
    fn a_restored_disk_is_what_was_saved(happenings in happenings()) {
        let mut scratches = Vec::new();
        let (scratch, mut file) = Scratch::new();
        scratches.push(scratch);
        let mut overlay = create(&file);
        let mut layers: Vec<File> = Vec::new();
        let mut chain: Vec<File> = Vec::new();
        let mut expected = std::collections::BTreeMap::new();
        for happening in happenings {
            match happening {
                Happening::Write(sector, _) if sector >= overlay.size().sector_count() => {}
                Happening::Grow => {
                    let size = overlay.size();
                    size.grow(size.sector_count() + 2, &file).unwrap();
                }
                Happening::Write(sector, value) => {
                    write(&mut overlay, &file, sector, value);
                    expected.insert(sector, value);
                }
                Happening::Fork if layers.len() < MAX_LAYERS && !overlay.is_empty() => {
                    overlay.finish_freeze(&file).unwrap();
                    let changes = overlay.changes().cloned();
                    layers.push(file);
                    let (scratch, new_file, new) = on_top(&layers);
                    scratches.push(scratch);
                    (file, overlay) = (new_file, new);
                    overlay.set_changes(changes);
                }
                Happening::Fork => {}
                Happening::Save(basis) => {
                    let layer = overlay.snapshot_layer(0, basis).unwrap();
                    if layer.part() == SavedPart::Full {
                        chain.clear();
                    }
                    if layer.part() != SavedPart::Nothing {
                        let (scratch, saved) = save(&layer, &file, &layers);
                        scratches.push(scratch);
                        chain.push(saved);
                    }
                    overlay.set_changes(Some(layer.changes_afterwards()));
                    let (_top, top, restored) = on_top(&chain);
                    let count = restored.size().sector_count();
                    prop_assert_eq!(count, overlay.size().sector_count());
                    let sectors: BTreeSet<_> = (0..5).chain(COUNT - 4..COUNT + 4).collect();
                    for sector in sectors {
                        let value = expected.get(&sector).copied().unwrap_or(0);
                        prop_assert_eq!(read(&restored, &top, &chain, sector), value);
                    }
                }
            }
        }
    }
}
