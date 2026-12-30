//! The images of the pmem devices, and their place in the guest memory.

use std::os::fd::OwnedFd;

use kiln_image::{Image, ImageAccess, ImageError, WhenInUse};
use kiln_memory::{AttachedFile, FileAccess, FileToAttach, GuestMemory, MemoryError};
use kiln_spec::PmemSpec;
use kiln_units::{ByteSize, GuestAddress};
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
    let access = access_to_image(spec);
    let image = open_or_adopt(
        &spec.path,
        access,
        passed,
        |path| Image::open(path, access),
        |file| Image::from_file(file, access, WhenInUse::Wait),
    );
    image.map_err(|error| error_of_pmem(spec, error.into()))
}

/// Uses a file of a client as the image of a new pmem device of a running machine.
pub(super) fn image_in_file(spec: &PmemSpec, file: OwnedFd) -> Result<Image, MachineError> {
    let image = Image::from_file(file.into(), access_to_image(spec), WhenInUse::Refuse);
    image.map_err(|error| error_of_pmem(spec, error.into()))
}

/// Maps the images of all pmem devices into the guest memory, in the order of the spec. A new
/// machine has no saved `addresses`, and neither has a snapshot of Kiln 1.0.
pub(super) fn attach_images(
    specs: &[PmemSpec],
    images: &[Image],
    addresses: &[GuestAddress],
    memory: &GuestMemory,
) -> Result<(), MachineError> {
    if !addresses.is_empty() && addresses.len() != specs.len() {
        return Err(MachineError::WrongState {
            problem: "the number of pmem devices differs from the spec",
        });
    }
    let mut addresses = addresses.iter().copied();
    let files = specs
        .iter()
        .zip(images)
        .map(|(spec, image)| file_to_attach(spec, image, addresses.next()));
    let files: Vec<_> = files.collect::<Result<_, _>>()?;
    let Some(first) = specs.first() else {
        return Ok(());
    };
    let attached = memory.attach_files(&files);
    attached.map_err(|error| error_of_pmem(first, PmemError::Map(error)))?;
    Ok(())
}

/// Maps the image of a new pmem device into the guest memory. The hypervisor and vhost-net do not
/// know the image yet.
pub(super) fn attach_image(
    spec: &PmemSpec,
    image: &Image,
    memory: &GuestMemory,
) -> Result<AttachedFile, MachineError> {
    let attached = memory.attach_files(&[file_to_attach(spec, image, None)?]);
    let attached = attached.map_err(|error| error_of_pmem(spec, PmemError::Map(error)))?;
    attached.into_iter().next().ok_or(MachineError::WrongState {
        problem: "the image of a pmem device is not attached",
    })
}

/// Returns the first guest address of each image, in the order of the spec.
pub(super) fn addresses_of_images(memory: &GuestMemory) -> Vec<GuestAddress> {
    let files = memory.attached_files().into_iter();
    files.map(|file| file.range().start).collect()
}

/// Describes the mapping of an image at `start`, or at the first free address.
fn file_to_attach<'image>(
    spec: &PmemSpec,
    image: &'image Image,
    start: Option<GuestAddress>,
) -> Result<FileToAttach<'image>, MachineError> {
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
        start,
    })
}

/// Returns the access to the image that the spec requests.
pub(super) fn access_to_image(spec: &PmemSpec) -> ImageAccess {
    if spec.read_only {
        ImageAccess::ReadOnly
    } else {
        ImageAccess::ReadWrite
    }
}

/// Returns the error for a pmem device.
pub(super) fn error_of_pmem(spec: &PmemSpec, source: PmemError) -> MachineError {
    MachineError::Pmem {
        id: spec.id.clone().unwrap_or_default(),
        path: spec.path.clone(),
        source,
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use std::fs::File;

    use kiln_memory::{Backing, RamRange};
    use rustix::fs::{MemfdFlags, memfd_create};
    use serde_json::json;

    use super::*;

    /// Returns a spec and an image of 2 MiB.
    fn device() -> (PmemSpec, Image) {
        let spec = serde_json::from_value(json!({ "path": "/image" })).unwrap();
        let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
        file.set_len(2 << 20).unwrap();
        (
            spec,
            Image::from_file(file, ImageAccess::ReadWrite, WhenInUse::Refuse).unwrap(),
        )
    }

    /// Returns the addresses in GiB of two images that a state with `saved` addresses in GiB has.
    fn restored(saved: &[u64]) -> Result<Vec<u64>, MachineError> {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_mib(2),
        };
        let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
        let (specs, images): (Vec<_>, Vec<_>) = [device(), device()].into_iter().unzip();
        let saved = saved.iter().map(|start| GuestAddress::new(start << 30));
        let saved: Vec<_> = saved.collect();
        attach_images(&specs, &images, &saved, &memory)?;
        let addresses = addresses_of_images(&memory).into_iter();
        Ok(addresses.map(|start| start.as_u64() >> 30).collect())
    }

    #[test]
    fn restored_images_keep_their_addresses_in_the_order_of_the_spec() {
        assert_eq!(restored(&[9, 5]).unwrap(), [9, 5]);
        // Kiln 1.0 did not save the addresses.
        assert_eq!(restored(&[]).unwrap(), [5, 6]);
    }

    #[test]
    fn invalid_saved_addresses_are_refused() {
        // One address too few, an address in the RAM, and the same address twice.
        for saved in [&[5][..], &[0, 5], &[5, 5]] {
            restored(saved).unwrap_err();
        }
    }
}
