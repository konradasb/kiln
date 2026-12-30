//! The files of a disk for which the device sends requests to the host.

/// A file of a disk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DiskFile {
    /// The base.
    Base,
    /// The overlay.
    Overlay,
    /// The frozen layer with this index.
    Layer(usize),
    /// A file that the image refers to, with its index among the served files.
    Referenced(usize),
}

impl DiskFile {
    /// Returns the index of the file among the served files of its disk.
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Base => 0,
            Self::Overlay => 1,
            Self::Layer(number) => number.saturating_add(2),
            Self::Referenced(index) => index,
        }
    }
}
