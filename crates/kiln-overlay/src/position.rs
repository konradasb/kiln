//! The position of an overlay on its disk, without the other files of the disk.
//!
//! A fork freezes the overlay of a VM and continues with a new one. If the command that forks is
//! killed, no program remains that knows whether the VM has made this step. The files know: the
//! freeze is in the header of the old overlay, and the header of the new one contains the ID of the
//! content below it.

use std::fs::File;

use crate::OverlayError;
use crate::header::{Identity, State};
use crate::overlay::read_header;

/// What the header of an overlay says about its position.
#[derive(Clone, Copy, Debug)]
pub struct OverlayPosition {
    /// The IDs of the content below the overlay, and including it.
    identity: Identity,
    /// Whether the overlay is a layer, or becomes one as soon as it is durable.
    is_frozen: bool,
}

impl OverlayPosition {
    /// Reads the position of an overlay. Returns `None` for a file that no VM has used yet: it is
    /// empty, or the host has crashed before the header became durable.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or is not an overlay.
    pub fn read(file: &File) -> Result<Option<Self>, OverlayError> {
        if file.metadata()?.len() == 0 {
            return Ok(None);
        }
        let header = read_header(file)?;
        if header.is_blank() {
            return Ok(None);
        }
        let (_, identity) = header.check()?;
        Ok(Some(Self {
            identity,
            is_frozen: matches!(header.state()?, State::Frozen | State::Freezing),
        }))
    }

    /// Returns whether the overlay is a layer, or becomes one as soon as it is durable. No guest
    /// writes to it any more.
    #[must_use]
    pub fn is_frozen(&self) -> bool {
        self.is_frozen
    }

    /// Returns whether the content directly below this overlay is that of `other`.
    #[must_use]
    pub fn is_on_top_of(&self, other: &Self) -> bool {
        self.identity.below == other.identity.id
    }
}

#[cfg(test)]
mod tests {
    use kiln_test_files::unlinked_file;

    use super::*;
    use crate::{Layers, Overlay, WhenNew};

    /// The size of the disk in sectors.
    const COUNT: u64 = 100;

    #[test]
    fn an_overlay_knows_what_is_below_it() {
        let [old, new, other] = [(); 3].map(|()| unlinked_file(b""));
        let position = |file: &File| OverlayPosition::read(file).unwrap();
        assert!(position(&old).is_none());
        let mut below = Overlay::open(&old, COUNT, Layers::none(COUNT), WhenNew::Create).unwrap();
        assert!(!position(&old).unwrap().is_frozen());

        // A VM creates the new overlay before the freeze.
        let layers = below.to_layers().unwrap();
        Overlay::open(&new, COUNT, layers, WhenNew::Create).unwrap();
        Overlay::open(&other, COUNT, Layers::none(COUNT), WhenNew::Create).unwrap();
        below.begin_freeze(&old).unwrap();
        assert!(position(&old).unwrap().is_frozen());
        below.finish_freeze(&old).unwrap();
        let [old, new, other] = [&old, &new, &other].map(|file| position(file).unwrap());
        assert!(old.is_frozen() && !new.is_frozen());
        assert!(new.is_on_top_of(&old) && !old.is_on_top_of(&new));
        assert!(!other.is_on_top_of(&old));
    }

    #[test]
    fn a_file_without_a_header_has_no_position() {
        let file = unlinked_file(b"");
        // The size became durable before a crash, and the header did not.
        file.set_len(1 << 20).unwrap();
        assert!(OverlayPosition::read(&file).unwrap().is_none());
        let error = OverlayPosition::read(&unlinked_file(&[1; 8192])).unwrap_err();
        assert!(matches!(error, OverlayError::NotAnOverlay), "{error}");
    }
}
