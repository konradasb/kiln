//! The images of the pmem devices, and their place in the guest memory.

use kiln_image::{Image, ImageAccess, ImageError, WhenInUse};
use kiln_memory::{FileAccess, FileToAttach, GuestMemory, MemoryError};
use kiln_spec::PmemSpec;
use kiln_units::ByteSize;
use thiserror::Error;

use super::MachineError;
use super::disk_files::open_or_adopt;
use super::passed_files::PassedFiles;

/// The reason why an image cannot be used for a pmem device.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PmemError {
    /// The image cannot be opened, or is in use.
    #[error(transparent)]
    Image(#[from] ImageError),
    /// The guest would lose the data that it writes behind the end of the image.
    #[error("the size of a writable image must be a multiple of 2 MiB, but is {size}")]
    PartialUnit {
        /// The size of the image.
        size: ByteSize,
    },
    /// The host cannot map the image.
    #[error(transparent)]
    Map(MemoryError),
}

/// Opens the image of a pmem device.
pub(super) fn open_pmem(spec: &PmemSpec, passed: &PassedFiles) -> Result<Image, MachineError> {
    let access = if spec.read_only {
        ImageAccess::ReadOnly
    } else {
        ImageAccess::ReadWrite
    };
    let image = open_or_adopt(
        &spec.path,
        access,
        passed,
        |path| Image::open(path, access),
        |file| Image::from_file(file, access, WhenInUse::Wait),
    );
    image.map_err(|error| error_of_pmem(spec, error.into()))
}

/// Maps the images of all pmem devices into the guest memory, in the order of the spec.
pub(super) fn attach_images(
    specs: &[PmemSpec],
    images: &[Image],
    memory: &GuestMemory,
) -> Result<(), MachineError> {
    let files = specs.iter().zip(images).map(|(spec, image)| {
        let size = image.size();
        let size = size.map_err(|error| error_of_pmem(spec, error.into()))?;
        let access = match image.access() {
            ImageAccess::ReadOnly => FileAccess::ReadOnly,
            ImageAccess::ReadWrite if size.is_multiple_of(GuestMemory::ATTACHED_FILE_UNIT) => {
                FileAccess::ReadWrite
            }
            ImageAccess::ReadWrite => {
                return Err(error_of_pmem(spec, PmemError::PartialUnit { size }));
            }
        };
        Ok(FileToAttach {
            file: image.file(),
            size,
            access,
            start: None,
        })
    });
    let files: Vec<_> = files.collect::<Result<_, _>>()?;
    let Some(first) = specs.first() else {
        return Ok(());
    };
    let attached = memory.attach_files(&files);
    attached.map_err(|error| error_of_pmem(first, PmemError::Map(error)))?;
    Ok(())
}

/// Returns the error for a pmem device.
pub(super) fn error_of_pmem(spec: &PmemSpec, source: PmemError) -> MachineError {
    MachineError::Pmem {
        id: spec.id.clone().unwrap_or_default(),
        path: spec.path.clone(),
        source,
    }
}
