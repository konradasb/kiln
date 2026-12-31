//! Layers in a message to another process.
//!
//! A fork uses its new layers before they are durable, and until then only the memory of the VM
//! process contains their maps. On Linux, the children inherit this memory. On macOS, they receive
//! a message.
//!
//! The message consists of a [`Start`] and the layers, from the lowest to the highest. Each layer
//! is the header of its file with the state `Frozen`, the number of map pages, and each page after
//! its index.

use std::sync::Arc;

use zerocopy::little_endian::U64;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use super::{ContentId, Layer, Layers};
use crate::OverlayError;
use crate::header::{Header, Identity, State};
use crate::sector_map::{MapPage, SectorMap};

/// The start of the message.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct Start {
    /// The size of the base in sectors.
    base_sector_count: U64,
    /// The ID of the contents below the lowest layer.
    below: [u8; 16],
    /// The number of layers.
    layer_count: U64,
}

/// The error for a message that is no list of layers.
const DAMAGED: OverlayError = OverlayError::Damaged {
    problem: "the message about it is invalid",
};

impl Layers {
    /// Returns a message from which another process can create the same layers. It includes the
    /// maps of layers that are not durable yet.
    #[must_use]
    pub fn to_message(&self) -> Vec<u8> {
        let start = Start {
            base_sector_count: self.base_sector_count.into(),
            below: self.below.0,
            layer_count: as_number(self.count()),
        };
        let mut message = start.as_bytes().to_vec();
        let mut below = self.below;
        for layer in &self.list {
            let identity = Identity {
                base_sector_count: self.base_sector_count,
                id: layer.id,
                below,
            };
            let header = Header::new(&layer.layout, State::Frozen, &identity);
            message.extend_from_slice(header.as_bytes());
            let page_count = as_number(layer.map.pages().count());
            message.extend_from_slice(page_count.as_bytes());
            for (index, page) in layer.map.pages() {
                message.extend_from_slice(U64::new(index).as_bytes());
                message.extend_from_slice(page.as_bytes());
            }
            below = layer.id;
        }
        message
    }

    /// Returns the layers in a message.
    ///
    /// # Errors
    ///
    /// Fails if the message is incomplete or invalid.
    pub fn from_message(message: &[u8]) -> Result<Self, OverlayError> {
        let mut rest = message;
        let start: Start = take(&mut rest)?;
        let below = ContentId(start.below);
        let mut layers = Self::on_top_of(below, start.base_sector_count.get());
        for _ in 0..start.layer_count.get() {
            let header: Header = take(&mut rest)?;
            let (layout, identity) = header.check()?;
            layers.check_base(&identity)?;
            layers.check_below(&layout, &identity)?;
            let page_count: U64 = take(&mut rest)?;
            let mut map = SectorMap::default();
            for _ in 0..page_count.get() {
                let index: U64 = take(&mut rest)?;
                let page: MapPage = take(&mut rest)?;
                if index.get() >= layout.page_count() {
                    return Err(DAMAGED);
                }
                map.add_page(index.get(), Arc::new(page));
            }
            if map.end() > layout.sector_count() {
                return Err(DAMAGED);
            }
            let id = identity.id;
            layers.push(Layer { id, layout, map })?;
        }
        if rest.is_empty() {
            Ok(layers)
        } else {
            Err(DAMAGED)
        }
    }
}

/// Returns a count in the format of the message.
fn as_number(count: usize) -> U64 {
    // The conversion cannot fail on a system with at most 64 bits.
    U64::new(u64::try_from(count).unwrap_or(u64::MAX))
}

/// Removes a value from the start of the message.
fn take<T: FromBytes>(rest: &mut &[u8]) -> Result<T, OverlayError> {
    let (value, after) = T::read_from_prefix(rest).map_err(|_| DAMAGED)?;
    *rest = after;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::layout::{Layout, SECTORS_IN_PAGE};

    /// The size of the base in sectors.
    const BASE: u64 = 100;

    /// Returns two layers, the higher of which is larger.
    fn layers() -> Layers {
        let mut layers = Layers::none(BASE);
        for (number, sector_count, sectors) in [
            (1, BASE, 3..9),
            (2, 3 * SECTORS_IN_PAGE, 5..SECTORS_IN_PAGE + 7),
        ] {
            let mut map = SectorMap::default();
            map.insert(sectors);
            let layer = Layer {
                id: ContentId([number; 16]),
                layout: Layout::growable(sector_count).unwrap(),
                map,
            };
            layers.push(layer).unwrap();
        }
        layers
    }

    #[test]
    fn a_message_preserves_the_layers() {
        for layers in [layers(), layers().above_lowest(1), Layers::none(BASE)] {
            let copy = Layers::from_message(&layers.to_message()).unwrap();
            assert_eq!(copy.count(), layers.count());
            assert_eq!(copy.id(), layers.id());
            assert_eq!(copy.below(), layers.below());
            assert_eq!(copy.sector_count(), layers.sector_count());
            assert_eq!(copy.base_sector_count(), BASE);
            for (copy, layer) in copy.list.iter().zip(&layers.list) {
                assert_eq!((copy.id, copy.layout), (layer.id, layer.layout));
                assert!(copy.map.pages().eq(layer.map.pages()));
                assert!(!copy.map.has_changes());
            }
        }
    }

    #[test]
    fn an_incomplete_or_longer_message_is_refused() {
        let message = layers().to_message();
        for end in (0..message.len()).step_by(97) {
            Layers::from_message(&message[..end]).unwrap_err();
        }
        Layers::from_message(&[&message[..], &[0]].concat()).unwrap_err();
    }

    #[test]
    fn a_map_page_behind_the_disk_is_refused() {
        let mut message = Layers::none(BASE).to_message();
        message[24] = 1;
        let layer = &layers().list[0];
        let identity = Identity {
            base_sector_count: BASE,
            id: layer.id,
            below: ContentId::BASE,
        };
        let header = Header::new(&layer.layout, State::Frozen, &identity);
        message.extend_from_slice(header.as_bytes());
        message.extend_from_slice(U64::new(1).as_bytes());
        let with_page = |index: u64, word: u64| {
            let mut page = SectorMap::empty_page();
            page[0] = word.into();
            let page = [U64::new(index).as_bytes(), page.as_bytes()].concat();
            Layers::from_message(&[&message[..], &page].concat())
        };
        with_page(0, 1).unwrap();
        with_page(1, 1).unwrap_err();
        with_page(u64::MAX, 1).unwrap_err();
        // The last sector, and the first one behind the end.
        let with_sector = |sector: usize| {
            let mut page = SectorMap::empty_page();
            page[sector / 64] = (1 << (sector % 64)).into();
            let page = [U64::new(0).as_bytes(), page.as_bytes()].concat();
            Layers::from_message(&[&message[..], &page].concat())
        };
        with_sector(99).unwrap();
        with_sector(100).unwrap_err();
    }

    proptest! {
        /// A changed message is refused, or contains valid layers.
        #[test]
        fn a_changed_message_never_panics(position in 0..20_000_usize, value: u8) {
            let mut message = layers().to_message();
            let position = position % message.len();
            message[position] = value;
            if let Ok(layers) = Layers::from_message(&message) {
                prop_assert!(layers.maps().all(|map| map.end() <= layers.sector_count()));
            }
        }
    }
}
