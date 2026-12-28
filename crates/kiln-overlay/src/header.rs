//! The header, which is the first page of an overlay.

use zerocopy::little_endian::{U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::OverlayError;
use crate::layers::ContentId;
use crate::layout::Layout;

/// The signature at the start of an overlay.
const MAGIC: [u8; 8] = *b"KILN-OVL";

/// The format version of new overlays.
const VERSION: u32 = 2;

/// The first format version. The disk has the size of its base, and the position of the data
/// follows from that size.
const VERSION_WITHOUT_GROWTH: u32 = 1;

/// The size of the reserved part of the page, which must be zero.
const REST: usize = 4096 - 72;

/// The state of an overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum State {
    /// A guest may write to the overlay.
    Writable,
    /// The overlay is a layer, and does not change any more.
    Frozen,
    /// The overlay does not change any more, but may not be durable yet.
    Freezing,
    /// The overlay is the copy of another one that a live migration has not completed.
    Incomplete,
}

impl State {
    /// Returns the number of the state in the header.
    fn number(self) -> u32 {
        match self {
            Self::Writable => 0,
            Self::Frozen => 1,
            Self::Freezing => 2,
            Self::Incomplete => 3,
        }
    }
}

/// What a header describes, apart from the state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Identity {
    /// The size of the base in sectors.
    pub(crate) base_sector_count: u64,
    /// The ID of the disk contents including this overlay.
    pub(crate) id: ContentId,
    /// The ID of the disk contents below this overlay.
    pub(crate) below: ContentId,
}

/// The layout of the header.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
pub(crate) struct Header {
    /// [`MAGIC`].
    magic: [u8; 8],
    /// [`VERSION`] or [`VERSION_WITHOUT_GROWTH`].
    version: U32,
    /// The number of the [`State`].
    state: U32,
    /// The size of the disk in sectors.
    sector_count: U64,
    /// The ID of the disk contents including this overlay.
    id: [u8; 16],
    /// The ID of the disk contents below this overlay.
    below: [u8; 16],
    /// The position of the data. Zero in the first version.
    data_start: U64,
    /// The size of the base in sectors. Zero in the first version.
    base_sector_count: U64,
    /// Reserved, and zero.
    rest: [u8; REST],
}

impl Header {
    /// Creates a header.
    pub(crate) fn new(layout: &Layout, state: State, identity: &Identity) -> Self {
        Self {
            magic: MAGIC,
            version: VERSION.into(),
            state: state.number().into(),
            sector_count: layout.sector_count().into(),
            id: identity.id.0,
            below: identity.below.0,
            data_start: layout.data_start().into(),
            base_sector_count: identity.base_sector_count.into(),
            rest: [0; REST],
        }
    }

    /// Returns a header of zeros, as a buffer for a read.
    pub(crate) fn blank() -> Self {
        Self {
            magic: [0; 8],
            version: 0.into(),
            state: 0.into(),
            sector_count: 0.into(),
            id: [0; 16],
            below: [0; 16],
            data_start: 0.into(),
            base_sector_count: 0.into(),
            rest: [0; REST],
        }
    }

    /// Returns whether all bytes are zero.
    pub(crate) fn is_blank(&self) -> bool {
        self.as_bytes().iter().all(|byte| *byte == 0)
    }

    /// Validates the header, and returns its contents.
    pub(crate) fn check(&self) -> Result<(Layout, Identity), OverlayError> {
        if self.magic != MAGIC {
            return Err(OverlayError::NotAnOverlay);
        }
        let sector_count = self.sector_count.get();
        let (layout, base_sector_count) = match self.version.get() {
            VERSION => (
                Layout::with_data_at(self.data_start.get(), sector_count),
                self.base_sector_count.get(),
            ),
            VERSION_WITHOUT_GROWTH => (Layout::compact(sector_count), sector_count),
            version => return Err(OverlayError::OtherVersion { version }),
        };
        self.state()?;
        let has_later_fields = self.data_start != 0 || self.base_sector_count != 0;
        let damaged = |problem| Err(OverlayError::Damaged { problem });
        if self.rest != [0; REST] || (self.version == VERSION_WITHOUT_GROWTH && has_later_fields) {
            return damaged("the reserved part of its header is not zero");
        }
        let identity = Identity {
            base_sector_count,
            id: ContentId(self.id),
            below: ContentId(self.below),
        };
        if identity.id == ContentId::BASE || identity.id == identity.below {
            return damaged("its header has no valid ID");
        }
        match layout {
            Some(layout) if sector_count >= base_sector_count => Ok((layout, identity)),
            _ => damaged("its header has an invalid size"),
        }
    }

    /// Returns the state.
    pub(crate) fn state(&self) -> Result<State, OverlayError> {
        let states = [
            State::Writable,
            State::Frozen,
            State::Freezing,
            State::Incomplete,
        ];
        let state = states
            .into_iter()
            .find(|state| self.state == state.number());
        state.ok_or(OverlayError::Damaged {
            problem: "its header has an unknown state",
        })
    }

    /// Changes the state.
    pub(crate) fn set_state(&mut self, state: State) {
        self.state = state.number().into();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::layout::PAGE_SIZE;

    const IDENTITY: Identity = Identity {
        base_sector_count: 5,
        id: ContentId([7; 16]),
        below: ContentId([8; 16]),
    };

    /// Returns a header as the first version of the format defines it.
    pub(crate) fn first_version(sector_count: u64, state: u32, id: u8, below: u8) -> Vec<u8> {
        let header = [
            &b"KILN-OVL"[..],
            &1_u32.to_le_bytes(),
            &state.to_le_bytes(),
            &sector_count.to_le_bytes(),
            &[id; 16],
            &[below; 16],
            &[0; 4040],
        ];
        header.concat()
    }

    /// Returns the outcome of the validation of these bytes.
    fn check(bytes: &[u8]) -> Result<(Layout, Identity), OverlayError> {
        Header::read_from_bytes(bytes).unwrap().check()
    }

    #[test]
    fn the_format_stays_as_it_is() {
        let layout = Layout::with_data_at(3 << 20, 0x0102_0304 >> 8).unwrap();
        let header = Header::new(&layout, State::Frozen, &IDENTITY);
        let expected = [
            &b"KILN-OVL"[..],
            &[2, 0, 0, 0, 1, 0, 0, 0],
            &[3, 2, 1, 0, 0, 0, 0, 0],
            &[7; 16],
            &[8; 16],
            &[0, 0, 0x30, 0, 0, 0, 0, 0],
            &[5, 0, 0, 0, 0, 0, 0, 0],
            &[0; 4024],
        ];
        assert_eq!(header.as_bytes(), expected.concat());
        assert_eq!(u64::try_from(size_of::<Header>()), Ok(PAGE_SIZE));
        assert_eq!(header.check().unwrap(), (layout, IDENTITY));
        assert!(!header.is_blank());
        assert!(Header::blank().is_blank());
    }

    #[test]
    fn a_header_of_the_first_version_is_valid() {
        let bytes = first_version(9, 0, 7, 8);
        let identity = Identity {
            base_sector_count: 9,
            ..IDENTITY
        };
        let expected = (Layout::compact(9).unwrap(), identity);
        assert_eq!(check(&bytes).unwrap(), expected);
        // The fields of the second version are reserved.
        for position in [56, 64] {
            let mut bytes = bytes.clone();
            bytes[position] = 1;
            let error = check(&bytes).unwrap_err();
            assert!(matches!(error, OverlayError::Damaged { .. }), "{error}");
        }
    }

    #[test]
    fn a_header_that_is_not_right_is_refused() {
        let layout = Layout::compact(7).unwrap();
        let valid = Header::new(&layout, State::Writable, &IDENTITY);
        let changed = |position: usize| {
            let mut bytes = valid.as_bytes().to_vec();
            bytes[position] ^= 0x10;
            check(&bytes).unwrap_err()
        };
        assert!(matches!(changed(0), OverlayError::NotAnOverlay));
        let error = changed(8);
        assert!(matches!(error, OverlayError::OtherVersion { version: 18 }));
        // The state, the position of the data, the size of the base and the reserved part.
        for position in [12, 56, 58, 64, 71, 72, 4095] {
            let error = changed(position);
            assert!(matches!(error, OverlayError::Damaged { .. }), "{error}");
        }
        // Without a valid ID.
        for id in [ContentId::BASE, IDENTITY.below] {
            let identity = Identity { id, ..IDENTITY };
            let nameless = Header::new(&layout, State::Writable, &identity);
            let error = nameless.check().unwrap_err();
            assert!(matches!(error, OverlayError::Damaged { .. }));
        }
    }
}
