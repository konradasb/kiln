//! The places from which an image can be imported.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::path::{Path, PathBuf};

use kiln_oci_image::{
    DiskSettings, Image, ImageArchive, ImageError, ImageReference, LayoutDirectory, Selection,
    decompress, write_disk,
};

use crate::error::StoreError;
use crate::process::{Task, run_confined};
use crate::store::{ImageStore, StoredImage};

/// A place with an image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImageSource {
    /// A directory with an OCI layout, or a tar archive with images.
    Path(PathBuf),
    /// A tar archive from standard input.
    StandardInput,
}

/// The result of an import.
#[derive(Clone, Debug)]
pub struct Imported {
    /// The image, with all its names.
    pub image: StoredImage,
    /// The names from this import.
    pub names: Vec<ImageReference>,
}

impl ImageStore {
    /// Imports an image, unless the store already contains it. The image gets the name `name`, or
    /// otherwise its names in the source. `is_wanted` is called regularly, and cancels the import
    /// when it returns false.
    ///
    /// This process must not have other threads.
    ///
    /// # Errors
    ///
    /// Fails if the source has no such image, if the image is invalid, if `name` has the digest of
    /// another image, or if the store cannot be written.
    pub fn import(
        &self,
        source: &ImageSource,
        selection: &Selection,
        name: Option<&ImageReference>,
        is_wanted: &dyn Fn() -> bool,
    ) -> Result<Imported, StoreError> {
        let path = match source {
            ImageSource::Path(path) => path,
            ImageSource::StandardInput => Path::new("/dev/stdin"),
        };
        let unusable = |source| StoreError::Source {
            path: path.to_owned(),
            source,
        };
        let file = match source {
            ImageSource::Path(path) if path.is_dir() => {
                let layout = LayoutDirectory::new(path);
                let image = layout.image(selection)?;
                let layers = image.open_layers(&layout)?;
                return self.convert(&image, layers, name, is_wanted);
            }
            ImageSource::Path(path) => File::open(path).map_err(unusable)?,
            ImageSource::StandardInput => {
                let input = io::stdin().as_fd().try_clone_to_owned();
                File::from(input.map_err(unusable)?)
            }
        };
        let archive = self.archive(&file, is_wanted, &unusable)?;
        let image = archive.image(selection)?;
        let layers = image.open_layers(&archive)?;
        self.convert(&image, layers, name, is_wanted)
    }

    /// Reads an archive. A compressed one, or one from a pipe, is first written to a temporary
    /// file.
    fn archive(
        &self,
        file: &File,
        is_wanted: &dyn Fn() -> bool,
        unusable: &dyn Fn(io::Error) -> StoreError,
    ) -> Result<ImageArchive, StoreError> {
        if file.metadata().map_err(unusable)?.is_file() {
            match ImageArchive::read(file.try_clone().map_err(unusable)?) {
                Err(ImageError::CompressedArchive) => {}
                result => return Ok(result?),
            }
        }
        let temporary = self.temporary_file()?;
        let kept = [file.as_raw_fd(), temporary.as_raw_fd()];
        let max_size = DiskSettings::default().max_size;
        let work = || Ok(decompress(file, &mut &temporary, max_size)?);
        run_confined(Task::Conversion, &kept, work, is_wanted)
            .inspect_err(|error| self.make_room_after(error))?;
        Ok(ImageArchive::read(temporary)?)
    }

    /// Converts an image in a confined process, and adds it to the store.
    fn convert<R: io::Read + Send + AsFd>(
        &self,
        image: &Image,
        layers: Vec<R>,
        name: Option<&ImageReference>,
        is_wanted: &dyn Fn() -> bool,
    ) -> Result<Imported, StoreError> {
        if let Some(name) = name.filter(|name| !image.can_have_name(name)) {
            return Err(StoreError::OtherDigest {
                name: name.to_string(),
                digest: *image.digest(),
            });
        }
        let names = name.map_or(image.names(), std::slice::from_ref);
        let stored = self.add(image, names, is_wanted, |disk| {
            write_confined(image, layers, disk, is_wanted)
        })?;
        Ok(Imported {
            image: stored,
            names: names.to_vec(),
        })
    }
}

/// Converts an image to a disk in a confined process.
pub(crate) fn write_confined<R: io::Read + Send + AsFd>(
    image: &Image,
    layers: Vec<R>,
    disk: &File,
    is_wanted: &dyn Fn() -> bool,
) -> Result<(), StoreError> {
    // The work moves the layers to the other process, so their files are listed before.
    let files = layers.iter().map(|layer| layer.as_fd().as_raw_fd());
    let mut kept: Vec<_> = files.collect();
    kept.push(disk.as_raw_fd());
    let settings = DiskSettings::default();
    let work = || {
        write_disk(image, layers, disk, settings)?;
        Ok(())
    };
    run_confined(Task::Conversion, &kept, work, is_wanted)
}
