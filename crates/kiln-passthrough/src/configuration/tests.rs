//! Tests of the configuration space, with a model of a real network card.

use proptest::prelude::*;

use super::*;
use crate::RegisterArea;
use crate::model::Model;

/// Returns the configuration space of the model for a guest.
fn configuration(model: &Model, width: BarWidth) -> GuestConfiguration {
    GuestConfiguration::new(model, width).unwrap()
}

/// Reads the whole space as the guest does.
fn seen(configuration: &GuestConfiguration, model: &Model) -> Vec<u8> {
    let mut space = model.space.lock().unwrap().clone();
    space.resize(EXPRESS_SIZE, 0xff);
    configuration.replace_own(0, &mut space);
    space
}

/// Returns the capabilities that a guest finds, by following the links.
fn capabilities(space: &[u8]) -> Vec<u8> {
    let mut found = Vec::new();
    let mut offset = usize::from(space[FIRST_CAPABILITY]);
    while offset != 0 {
        found.push(space[offset]);
        offset = space[offset + 1].into();
    }
    found
}

/// Returns the extended capabilities that a guest finds.
fn extended_capabilities(space: &[u8]) -> Vec<u16> {
    let mut found = Vec::new();
    let mut offset = 0x100;
    while offset != 0 {
        let header = word(space, offset);
        found.push(u16::try_from(header & 0xffff).unwrap());
        offset = usize::try_from(header >> 20).unwrap();
    }
    found
}

#[test]
fn a_guest_sees_the_function_without_what_it_cannot_use() {
    let model = Model::network_card();
    let configuration = configuration(&model, BarWidth::Bits64);
    let space = seen(&configuration, &model);
    // The identity is that of the function.
    assert_eq!(space[..4], [0xec, 0x10, 0x25, 0x81]);
    // The guest sees one function, no expansion ROM and no interrupt pin.
    assert_eq!(space[HEADER_TYPE], 0);
    assert_eq!(space[0x30..0x34], [0; 4]);
    assert_eq!(space[0x3d], 0);
    // MSI is hidden, because there is MSI-X.
    assert_eq!(capabilities(&space), [0x01, 0x10, 0x11, 0x03]);
    assert_eq!(extended_capabilities(&space), [1, 2, 3]);
    let bars: Vec<_> = configuration
        .bars
        .iter()
        .map(|bar| bar.map(|bar| bar.size))
        .collect();
    assert_eq!(bars, [None, None, Some(0x1_0000), None, Some(0x4000), None]);
    let Some(InterruptPlace::Msix(place)) = configuration.interrupts else {
        panic!("{:?}", configuration.interrupts);
    };
    assert_eq!(
        (place.vectors, place.table, place.pending),
        (32, (4, 0), (4, 0x800))
    );
}

#[test]
fn a_guest_sizes_and_moves_the_bars() {
    let model = Model::network_card();
    for width in [BarWidth::Bits64, BarWidth::Bits32] {
        let mut configuration = configuration(&model, width);
        configuration.place_bar(2, 0xc200_0000);
        let is_wide = width == BarWidth::Bits64;
        assert_eq!(
            configuration.own_word(0x18),
            0xc200_0000 | if is_wide { 4 } else { 0 }
        );
        // All ones give the size.
        assert_eq!(configuration.write(0x18, &[0xff; 4]), []);
        assert_eq!(configuration.write(0x1c, &[0xff; 4]), []);
        assert_eq!(configuration.own_word(0x18) & !0xf, 0xffff_0000);
        assert_eq!(
            configuration.own_word(0x1c),
            if is_wide { u32::MAX } else { 0 }
        );
        configuration.write(0x18, &0xd000_0000_u32.to_le_bytes());
        configuration.write(0x1c, &0x12_u32.to_le_bytes());
        assert_eq!(configuration.bar_ranges(), [None; BAR_COUNT]);
        // The function receives the command register.
        assert_eq!(
            configuration.write(0x04, &[0x06, 0x04]),
            [(4, &[0x06, 0x04][..])]
        );
        let start = if is_wide { 0x12_d000_0000 } else { 0xd000_0000 };
        let size = 0x1_0000;
        assert_eq!(
            configuration.bar_ranges()[2],
            Some(BusRange { start, size })
        );
        // The BARs of the function in the host keep their addresses.
        assert_eq!(model.register(0x18), 0xa131_0004);
    }
}

#[test]
fn a_guest_cannot_suspend_the_function() {
    let model = Model::network_card();
    let mut configuration = configuration(&model, BarWidth::Bits64);
    // The second byte of the register is that of the function.
    assert_eq!(
        configuration.write(0x44, &[0x03, 0x81]),
        [(0x45, &[0x81][..])]
    );
    assert_eq!(configuration.own_word(0x44) & 0xff, 0x0b);
}

#[test]
fn hidden_extended_capabilities_are_skipped() {
    let model = Model::network_card();
    // SR-IOV first, and resizable BARs between the others.
    for (offset, header) in [
        (0x100, 0x1481_0010_u32),
        (0x148, 0x1681_0002),
        (0x168, 0x1801_0015),
        (0x180, 0x0001_0003),
    ] {
        let mut space = model.space.lock().unwrap();
        space[offset..offset + 4].copy_from_slice(&header.to_le_bytes());
    }
    let configuration = configuration(&model, BarWidth::Bits64);
    assert_eq!(
        extended_capabilities(&seen(&configuration, &model)),
        [0, 2, 3]
    );
}

#[test]
fn a_function_without_msix_has_one_message() {
    let model = Model::network_card();
    // The next capability follows PCI Express directly.
    model.space.lock().unwrap()[0x71] = 0xd0;
    let mut configuration = configuration(&model, BarWidth::Bits64);
    assert_eq!(
        capabilities(&seen(&configuration, &model)),
        [0x01, 0x05, 0x10, 0x03]
    );
    let place = InterruptPlace::Msi(MsiPlace {
        capability: 0x50,
        is_64_bit: true,
    });
    assert_eq!(configuration.interrupts, Some(place));
    // The guest cannot request several messages.
    configuration.write(0x52, &[0xff, 0xff]);
    assert_eq!(configuration.own_word(0x50) >> 16, 0x0081);
}

#[test]
fn an_unsupported_function_is_refused() {
    for (offset, value) in [(HEADER_TYPE, 0x01), (HEADER_TYPE, 0x02)] {
        let model = Model::network_card();
        model.space.lock().unwrap()[offset] = value;
        let refused = GuestConfiguration::new(&model, BarWidth::Bits64);
        assert!(matches!(refused, Err(ConfigurationProblem::Unsupported(_))));
    }
    let model = Model::new(vec![0; 64], Vec::new());
    assert!(GuestConfiguration::new(&model, BarWidth::Bits64).is_err());
}

#[test]
fn a_conventional_function_has_no_extended_space() {
    let model = Model::network_card();
    model.space.lock().unwrap().truncate(0x100);
    let configuration = configuration(&model, BarWidth::Bits64);
    assert!(
        seen(&configuration, &model)[0x100..]
            .iter()
            .all(|byte| *byte == 0)
    );
}

proptest! {
    /// The function itself is not trusted either: a guest could have changed its firmware.
    #[test]
    fn an_arbitrary_space_is_filtered(
        mut space in proptest::collection::vec(any::<u8>(), EXPRESS_SIZE),
        writes in proptest::collection::vec((0..EXPRESS_SIZE, any::<[u8; 4]>()), 0..20),
    ) {
        space[HEADER_TYPE] &= SEVERAL_FUNCTIONS;
        let bars = vec![RegisterArea { size: 0x1000, mappable: vec![] }; BAR_COUNT];
        let model = Model::new(space, bars);
        let mut configuration = configuration(&model, BarWidth::Bits64);
        for (offset, data) in writes {
            for (position, part) in configuration.write(offset, &data) {
                prop_assert!(!(BARS..BARS + 24).contains(&position), "{position}");
                prop_assert!(position >= offset && position + part.len() <= offset + 4);
            }
        }
        for range in configuration.bar_ranges().into_iter().flatten() {
            prop_assert!(range.start.is_multiple_of(range.size));
        }
    }
}
