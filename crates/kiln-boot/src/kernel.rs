//! The position of a kernel in guest memory. Each architecture has its own kernel formats.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use kiln_units::GuestAddress;
use zerocopy::{FromBytes, IntoBytes};

use crate::BootError;
use crate::image_loading::Image;

/// A validated kernel with its position in guest memory. It is not loaded yet.
#[derive(Debug)]
pub(crate) struct PlacedKernel<'file> {
    /// The start of the image in guest memory.
    pub(crate) start: GuestAddress,
    /// The end of the memory that the kernel uses before it reads the memory map.
    pub(crate) end: GuestAddress,
    /// The parts of the file to load.
    pub(crate) images: Vec<Image<'file>>,
}

/// Reads a structure from a file. Returns `None` if the file is too short.
pub(crate) fn read_structure<T: FromBytes + IntoBytes>(
    file: &File,
    position: u64,
) -> Result<Option<T>, BootError> {
    let mut structure = T::new_zeroed();
    match file.read_exact_at(structure.as_mut_bytes(), position) {
        Ok(()) => Ok(Some(structure)),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(source) => Err(BootError::ReadKernel { source }),
    }
}
