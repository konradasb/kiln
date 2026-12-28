//! Tests of overlays that arrive from another host.

use super::super::tests::{COUNT, Scratch, create, open};
use super::super::{Place, WhenNew};
use super::*;

/// The outline of an overlay directly above the base.
const OUTLINE: OverlayOutline = OverlayOutline {
    sector_count: COUNT,
    base_sector_count: COUNT,
    below: 0,
};

#[test]
fn an_overlay_is_usable_only_when_it_is_complete() {
    let (_scratch, file) = Scratch::new();
    let mut received = ReceivedOverlay::create(&file, &OUTLINE, Layers::none(COUNT)).unwrap();
    received.insert(5..9);
    let is_incomplete = || {
        let error = open(&file).unwrap_err();
        assert!(matches!(error, OverlayError::Incomplete), "{error}");
        let error = Layers::open([&file], COUNT).unwrap_err();
        assert!(matches!(error, OverlayError::Incomplete), "{error}");
    };
    is_incomplete();
    received.commit(&file).unwrap();
    is_incomplete();
    assert!(received.contains_any(0..6) && received.contains_any(8..20));
    assert!(!received.contains_any(0..5) && !received.contains_any(9..COUNT));

    received.complete(&file).unwrap();
    let overlay = open(&file).unwrap();
    assert_eq!(overlay.run(5..COUNT).place, Place::Overlay);
    assert_eq!(overlay.run(5..COUNT).end, 9);
    // The disk can still grow.
    overlay.size().grow(2 * COUNT, &file).unwrap();

    received.revoke(&file).unwrap();
    is_incomplete();
}

#[test]
fn a_copy_needs_the_same_base_and_layers() {
    let (_layer, layer_file) = Scratch::new();
    create(&layer_file).finish_freeze(&layer_file).unwrap();
    let layers = Layers::open([&layer_file], COUNT).unwrap();
    let (_own, own_file) = Scratch::new();
    let overlay = Overlay::open(&own_file, COUNT, layers.clone(), WhenNew::Create).unwrap();
    let refusal = |outline: OverlayOutline, layers: &Layers| {
        let (_scratch, file) = Scratch::new();
        let error = ReceivedOverlay::create(&file, &outline, layers.clone()).unwrap_err();
        assert_eq!(file.metadata().unwrap().len(), 0, "the file is unchanged");
        error
    };
    let outline = overlay.outline(1);
    let error = refusal(outline, &Layers::none(COUNT));
    assert!(matches!(error, OverlayError::OtherLayers), "{error}");
    // Without the layer in the spec, its sectors are a part of the copy.
    assert_eq!(overlay.outline(0), OUTLINE);
    let error = refusal(OUTLINE, &layers);
    assert!(matches!(error, OverlayError::OtherLayers), "{error}");
    let error = refusal(OUTLINE, &Layers::none(COUNT - 1));
    assert!(matches!(error, OverlayError::OtherDisk { .. }), "{error}");
    let sized = |sector_count| OverlayOutline {
        sector_count,
        ..OUTLINE
    };
    let error = refusal(sized(COUNT - 1), &Layers::none(COUNT));
    assert!(matches!(error, OverlayError::Damaged { .. }), "{error}");
    let error = refusal(sized(u64::MAX), &Layers::none(COUNT));
    assert!(matches!(error, OverlayError::DiskTooLarge), "{error}");

    let (_scratch, file) = Scratch::new();
    let mut received = ReceivedOverlay::create(&file, &outline, layers.clone()).unwrap();
    received.complete(&file).unwrap();
    Overlay::open(&file, COUNT, layers, WhenNew::Refuse).unwrap();
}
