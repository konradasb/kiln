//! Tests of the transfer of a disk while its guest writes.

use std::fs::File;
use std::os::unix::fs::FileExt;

use proptest::prelude::*;

use super::super::Place;
use super::super::received::ReceivedOverlay;
use super::super::tests::{COUNT, Scratch, create, open};
use super::*;
use crate::{Layers, SnapshotBasis, StepOutcome, WhenNew};

/// Fills sectors with one byte value, like a guest write.
fn write(overlay: &mut Overlay, file: &File, sectors: Range<u64>, value: u8) {
    for sector in sectors.clone() {
        let position = overlay.data_position(Place::Overlay, sector).unwrap();
        file.write_all_at(&[value; 512], position).unwrap();
    }
    overlay.insert(sectors);
}

/// Returns all sectors of a pass.
fn sectors_of(pass: &LocatedSectors) -> Vec<Range<u64>> {
    let (mut next, mut sectors) = (0, Vec::new());
    while let Some(piece) = pass.next_piece(next) {
        next = piece.sectors.end;
        sectors.push(piece.sectors);
    }
    sectors
}

/// Copies the sectors of a pass from the files of the overlay and its only layer.
fn copy(pass: &LocatedSectors, from: [&File; 2], received: &mut ReceivedOverlay, to: &File) {
    let mut next = 0;
    while let Some(piece) = pass.next_piece(next) {
        let from = match piece.place {
            Place::Overlay => from[0],
            Place::Layer(0) => from[1],
            place => panic!("{place:?} is not copied"),
        };
        for sector in piece.sectors.clone() {
            let mut data = [0; 512];
            let position = pass.source_position(piece.place, sector).unwrap();
            from.read_exact_at(&mut data, position).unwrap();
            to.write_all_at(&data, received.data_position(sector))
                .unwrap();
        }
        next = piece.sectors.end;
        received.insert(piece.sectors);
    }
}

#[test]
fn each_pass_has_the_sectors_written_since() {
    let (_scratch, file) = Scratch::new();
    let mut overlay = create(&file);
    overlay.insert(5..9);
    let mut transfer = overlay.begin_transfer().unwrap();
    transfer.add_all_above(0);
    assert_eq!(transfer.remaining_count(), 4);
    let first = transfer.take_remaining().next_piece(0).unwrap();
    assert_eq!(first.sectors, 5..9);
    assert_eq!(transfer.remaining_count(), 0);

    // An overwritten sector, a new one, and a failed write to an existing and an absent one.
    overlay.insert(6..7);
    overlay.insert(COUNT - 1..COUNT);
    overlay.note_failed_write(8..10);
    transfer.note_written();
    assert_eq!(transfer.remaining_count(), 3);
    let pass = transfer.take_remaining();
    assert_eq!(sectors_of(&pass), [6..7, 8..9, COUNT - 1..COUNT]);
    assert_eq!(
        pass.next_piece(COUNT - 1).unwrap().place,
        Place::Overlay,
        "the new sector is in the overlay"
    );
    transfer.note_written();
    assert_eq!(sectors_of(&transfer.take_remaining()), []);
}

#[test]
fn a_dropped_transfer_ends_its_log() {
    let (_scratch, file) = Scratch::new();
    let mut overlay = create(&file);
    let transfer = overlay.begin_transfer().unwrap();
    assert!(overlay.write_log.0.upgrade().is_some());
    drop(transfer);
    assert!(overlay.write_log.0.upgrade().is_none());
    overlay.insert(1..2);
}

#[test]
fn a_transfer_leaves_the_changes_since_the_last_snapshot() {
    let (_scratch, file) = Scratch::new();
    let mut overlay = create(&file);
    let first = overlay.snapshot_layer(0, SnapshotBasis::ListedLayers);
    overlay.set_changes(Some(first.unwrap().changes_afterwards()));
    let mut transfer = overlay.begin_transfer().unwrap();
    overlay.insert(3..4);
    transfer.note_written();
    drop(transfer.take_remaining());
    let second = overlay.snapshot_layer(0, SnapshotBasis::LastSnapshot);
    assert_eq!(second.unwrap().sector_count(), 1);
}

#[test]
fn an_overlay_after_a_failed_sync_is_not_transferred() {
    let (_scratch, file) = Scratch::new();
    let mut overlay = create(&file);
    overlay.insert(0..1);
    overlay.begin_commit().unwrap();
    overlay.next_step().unwrap();
    overlay.end_step(StepOutcome::Failed);
    overlay.begin_transfer().unwrap_err();
}

proptest! {
    // Each case waits several times for the storage.
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// The copy has the last content of every sector, whatever the guest writes between and during
    /// the passes, and also if a part of the content is in a layer that is not listed.
    #[test]
    fn a_copy_matches_its_source(
        in_layer in prop::collection::vec(ranges(), 0..4),
        before in prop::collection::vec(ranges(), 0..4),
        during in prop::collection::vec((any::<bool>(), ranges()), 0..12),
    ) {
        let [(_layer, layer_file), (_own, file), (_copy, copy_file)] =
            [(); 3].map(|()| Scratch::new());
        let mut value = 0;
        let mut next = || { value += 1; value };
        let mut layer = create(&layer_file);
        for range in in_layer {
            write(&mut layer, &layer_file, range, next());
        }
        layer.finish_freeze(&layer_file)?;
        let layers = Layers::open([&layer_file], COUNT)?;
        let mut overlay = Overlay::open(&file, COUNT, layers, WhenNew::Create)?;
        for range in before {
            write(&mut overlay, &file, range, next());
        }

        let outline = overlay.outline(0);
        let mut received = ReceivedOverlay::create(&copy_file, &outline, Layers::none(COUNT))?;
        let mut transfer = overlay.begin_transfer()?;
        transfer.add_all_above(0);
        let from = [&file, &layer_file];
        for (is_during_pass, range) in during {
            let pass = transfer.take_remaining();
            if is_during_pass {
                write(&mut overlay, &file, range, next());
                copy(&pass, from, &mut received, &copy_file);
            } else {
                copy(&pass, from, &mut received, &copy_file);
                write(&mut overlay, &file, range, next());
            }
            transfer.note_written();
        }
        copy(&transfer.take_remaining(), from, &mut received, &copy_file);
        received.complete(&copy_file)?;

        let copied = open(&copy_file)?;
        for sector in (0..COUNT).filter(|sector| sector % 32_768 < 40 || sector % 32_768 > 32_740) {
            let read = |overlay: &Overlay, files: [&File; 2]| {
                let place = overlay.run(sector..sector + 1).place;
                let file = match place {
                    Place::Overlay => files[0],
                    Place::Layer(_) => files[1],
                    Place::Base | Place::BeyondBase => return None,
                };
                let mut byte = [0];
                let position = overlay.data_position(place, sector).unwrap();
                file.read_exact_at(&mut byte, position).unwrap();
                Some(byte[0])
            };
            prop_assert_eq!(read(&copied, [&copy_file; 2]), read(&overlay, from), "{}", sector);
        }
    }
}

/// Generates short ranges at the start of the disk and around a boundary of map pages.
fn ranges() -> impl Strategy<Value = Range<u64>> {
    let start = prop_oneof![0..20_u64, 32_750..32_780_u64];
    (start, 1..9_u64).prop_map(|(start, count)| start..start + count)
}
