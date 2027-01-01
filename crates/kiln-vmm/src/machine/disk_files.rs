//! Opens the files of a disk: its image, its overlay and its layers. The image can also come from a
//! disk server. The files of a disk that is added to a running VM are already open.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use kiln_block::{
    Disk, DiskError, ImageFormat, LayerFile, NewOverlay, OnTimeout, OverlayError, OverlayLocation,
    OverlayOutline, PassedOverlay, ReceivedOverlayFile, ServerError, ServerFiles, ServerSettings,
    WhenNew,
};
use kiln_image::{Image, ImageAccess, ImageError, PageCache, WhenInUse};
use kiln_spec::{DiskFormat, DiskServerSpec, DiskSpec, MemorySpec, OnDiskTimeout, PassedPath};

use super::MachineError;
use super::check_contents;
use super::host_files::DiskOrigin;
use super::passed_files::{PassedFiles, Use, is_out_of_reach};
use super::virtio_devices::{error_of_disk, error_of_overlay};
#[cfg(test)]
use super::{DiskIdentity, RestoredDisks};
use crate::system;

/// The open files of a disk that is added to a running VM. The confined process of the VM cannot
/// open files.
#[derive(Debug)]
pub struct DiskFiles {
    /// The image or block device. The file is open for writing only if the guest writes to the disk
    /// itself. For a disk with a disk server, this is a non-blocking connection to the server,
    /// which has already answered `hello`.
    pub image: OwnedFd,
    /// The directory of the socket, if the spec of the disk has a disk server. Kiln uses the
    /// directory to connect again after a restart of the server.
    pub server_directory: Option<OwnedFd>,
    /// The overlay, if the spec of the disk has one.
    pub overlay: Option<OverlayFiles>,
}

/// The open file of an overlay, which is created if it does not exist.
#[derive(Debug)]
pub struct OverlayFiles {
    /// The file, open for reading and writing.
    pub writable: OwnedFd,
    /// The same file, opened separately and read-only.
    pub readable: OwnedFd,
}

/// Returns the disk in these files. The function does not wait for files that are in use, because
/// a confined thread may not sleep.
pub(super) fn disk_in_files(spec: &DiskSpec, files: DiskFiles) -> Result<Disk, MachineError> {
    let disk = content_in_files(spec, files.image, files.server_directory);
    let disk = disk.and_then(|disk| match spec.size {
        Some(size) => disk.with_min_size(size),
        None => Ok(disk),
    });
    let disk = disk.map_err(|source| error_of_disk(spec, source))?;
    let location = match (&spec.overlay, &spec.temporary_overlay) {
        (Some(path), _) => OverlayLocation::File(path.clone()),
        (None, Some(directory)) => OverlayLocation::Temporary(directory.clone()),
        (None, None) => return Ok(disk),
    };
    let overlay = files.overlay.ok_or(DiskError::NotAPassedOverlay);
    let overlay = overlay.and_then(|OverlayFiles { writable, readable }| {
        PassedOverlay::from_files(location, File::from(writable), File::from(readable))
    });
    let disk = overlay.and_then(|overlay| disk.with_passed_overlay(overlay));
    disk.map_err(|source| error_of_overlay(spec, source))
}

/// Returns the disk without its overlay, whose image is a file or comes from a disk server.
fn content_in_files(
    spec: &DiskSpec,
    image: OwnedFd,
    server_directory: Option<OwnedFd>,
) -> Result<Disk, DiskError> {
    let id = spec.id.as_deref().unwrap_or_default();
    if let Some(server) = &spec.server {
        let files = ServerFiles {
            connection: image,
            directory: server_directory.ok_or(ServerError::NotADirectory)?,
        };
        return Disk::from_server_files(settings_of(spec, server), files, id);
    }
    let image = Image::from_file(image.into(), access_to_image(spec), WhenInUse::Refuse)?;
    let image = image.suited_to(page_cache_of(spec))?;
    match format_of(spec) {
        None => Ok(Disk::from_image(image, id)?),
        Some(format) => Disk::from_formatted_image(image, format, &[], id),
    }
}

/// Returns whether the files of a disk use or bypass the page cache of the host.
pub(super) fn page_cache_of(spec: &DiskSpec) -> PageCache {
    if spec.direct_io {
        PageCache::Bypassed
    } else {
        PageCache::Used
    }
}

/// Returns the access of the guest to the image or block device itself.
fn access_to_image(spec: &DiskSpec) -> ImageAccess {
    if spec.read_only || spec.has_overlay() {
        ImageAccess::ReadOnly
    } else {
        ImageAccess::ReadWrite
    }
}

/// Returns the format of the image, unless it is raw.
pub(super) fn format_of(spec: &DiskSpec) -> Option<ImageFormat> {
    match spec.format {
        DiskFormat::Raw => None,
        DiskFormat::Qcow2 => Some(ImageFormat::Qcow2),
        DiskFormat::Vhd => Some(ImageFormat::Vhd),
        DiskFormat::Vhdx => Some(ImageFormat::Vhdx),
        DiskFormat::Vmdk => Some(ImageFormat::Vmdk),
    }
}

/// Opens a disk, with its overlay if there is one. `origin` is the source of the disk's contents,
/// `memory` determines whether changes are tracked, and `passed` contains files that are already
/// open.
pub(super) fn open_disk(
    spec: &DiskSpec,
    origin: &DiskOrigin,
    memory: &MemorySpec,
    passed: &PassedFiles,
) -> Result<Disk, MachineError> {
    let disk = open_base(spec, passed)?;
    if !spec.has_overlay() {
        return Ok(disk);
    }
    let saved = match origin {
        DiskOrigin::New => None,
        DiskOrigin::Saved { disks, .. } => disks.files_of(spec),
    };
    let disk = match spec.size {
        Some(size) => disk.with_min_size(size),
        None => Ok(disk),
    };
    let disk = disk.map_err(|source| error_of_disk(spec, source))?;
    let disk = with_overlay(disk, spec, origin, saved, passed).and_then(|disk| {
        if let (Some(files), DiskOrigin::Saved { identities, .. }) = (saved, origin) {
            let highest = files.last().or(spec.layers.last());
            let id = spec.id.as_deref().unwrap_or_default();
            check_contents(
                identities,
                id,
                disk.contents_of_layers()?,
                highest.map(PathBuf::as_path),
            )?;
        }
        Ok(disk)
    });
    let disk = disk.map_err(|source| error_of_overlay(spec, source))?;
    if saved.is_some() && memory.track_changes {
        disk.count_changes_since_restore();
    }
    Ok(disk)
}

/// Opens the disk of a restored or migrated guest, for tests without a VM.
#[cfg(test)]
pub(crate) fn open_restored_disk(
    spec: &DiskSpec,
    disks: RestoredDisks,
    identities: Vec<DiskIdentity>,
) -> Result<Disk, MachineError> {
    let origin = DiskOrigin::Saved { disks, identities };
    let passed = PassedFiles::default();
    open_disk(spec, &origin, &MemorySpec::default(), &passed)
}

/// Creates the file for the overlay that a migration copies to this host. `contents` describes the
/// overlay on the source.
///
/// # Errors
///
/// Fails if the disk has no persistent overlay, if the file exists or cannot be created, if the
/// base or a layer cannot be opened, or if they do not match those of the source.
pub(crate) fn receive_overlay(
    spec: &DiskSpec,
    contents: &OverlayOutline,
    passed: &PassedFiles,
) -> Result<ReceivedOverlayFile, MachineError> {
    let disk = open_base(spec, passed)?;
    let path = spec.overlay.as_deref();
    // An open file cannot be created, or removed after a failure.
    let path = path.filter(|path| PassedPath::parse(*path).is_none());
    let received = path.ok_or(DiskError::NoPathForOverlay).and_then(|path| {
        let layers = listed_layers(spec, passed)?;
        disk.receive_overlay(path, &layers, contents)
    });
    received.map_err(|source| error_of_overlay(spec, source))
}

/// Opens the image of a disk, or connects to its server.
fn open_base(spec: &DiskSpec, passed: &PassedFiles) -> Result<Disk, MachineError> {
    let disk = match (&spec.server, format_of(spec)) {
        (Some(server), _) => {
            let id = spec.id.as_deref().unwrap_or_default();
            Disk::from_server(settings_of(spec, server), id)
        }
        (None, format) => open_content(spec, format, passed),
    };
    disk.map_err(|source| error_of_disk(spec, source))
}

/// Returns the settings for the connection of a disk to its server.
fn settings_of(disk: &DiskSpec, server: &DiskServerSpec) -> ServerSettings {
    ServerSettings {
        socket: disk.path.clone(),
        image: server.image.clone(),
        timeout: server.timeout(),
        on_timeout: action_on(server.on_timeout),
    }
}

/// Returns the action for this setting.
fn action_on(on_timeout: OnDiskTimeout) -> OnTimeout {
    match on_timeout {
        OnDiskTimeout::Fail => OnTimeout::FailRead,
        OnDiskTimeout::Stop => OnTimeout::StopVm,
    }
}

/// Opens the image file or the block device of a disk. An image with a `format` is not raw, and can
/// refer to other files, which this function opens too.
fn open_content(
    spec: &DiskSpec,
    format: Option<ImageFormat>,
    passed: &PassedFiles,
) -> Result<Disk, DiskError> {
    let access = access_to_image(spec);
    let page_cache = page_cache_of(spec);
    let image = open_or_adopt(
        &spec.path,
        access,
        passed,
        |path| Image::open_with(path, access, page_cache),
        |file| Image::from_file(file, access, WhenInUse::Wait)?.suited_to(page_cache),
    )?;
    let id = spec.id.as_deref().unwrap_or_default();
    match format {
        None => Ok(Disk::from_image(image, id)?),
        Some(format) => Disk::from_formatted_image(image, format, &spec.referenced_files, id),
    }
}

/// Logs a warning if a raw image starts like an image in another format.
pub(super) fn warn_about_format(disk: &Disk) {
    if let Some(format) = disk.format_suggested_by_content() {
        log::warn!(
            "disk {} starts like a {format} image, but its `format` is `raw`, so the guest sees \
             the file as it is",
            disk.id()
        );
    }
}

/// Opens an image with `open`. If this process cannot open it, but has received a descriptor of it,
/// returns the result of `adopt` for this descriptor.
pub(super) fn open_or_adopt<T>(
    path: &Path,
    access: ImageAccess,
    passed: &PassedFiles,
    open: impl FnOnce(&Path) -> Result<T, ImageError>,
    adopt: impl FnOnce(File) -> Result<T, ImageError>,
) -> Result<T, ImageError> {
    let purpose = match access {
        ImageAccess::ReadOnly => Use::Read,
        ImageAccess::ReadWrite => Use::Write,
    };
    let file = passed.find_for(path, purpose).map_err(ImageError::Open)?;
    let Some(file) = file else {
        return open(path);
    };
    let path = system::path_of(file).map_err(ImageError::Open);
    match path.and_then(|path| open(&path)) {
        Err(ImageError::Open(error)) if is_out_of_reach(&error) => {
            adopt(file.try_clone_to_owned().map_err(ImageError::Open)?.into())
        }
        result => result,
    }
}

/// Adds the overlay and the layers of the spec to a disk. `saved` contains the files of this disk
/// in a snapshot, if any.
fn with_overlay(
    disk: Disk,
    spec: &DiskSpec,
    origin: &DiskOrigin,
    saved: Option<&[PathBuf]>,
    passed: &PassedFiles,
) -> Result<Disk, DiskError> {
    let reopenable = |path, purpose| passed.reopenable(path, purpose).map_err(ImageError::Open);
    let layers = listed_layers(spec, passed)?;
    if let Some(path) = &spec.overlay {
        let path = reopenable(path, Use::Write)?;
        return match (origin, saved) {
            (_, Some(_)) => disk.with_unwritten_overlay(&path, &layers),
            (DiskOrigin::New, None) => disk.with_overlay(&path, &layers, WhenNew::Create),
            (DiskOrigin::Saved { .. }, None) => disk.with_overlay(&path, &layers, WhenNew::Refuse),
        };
    }
    if matches!(origin, DiskOrigin::Saved { .. }) && saved.is_none() {
        // A manipulated snapshot can lack the files of the disk.
        return Err(OverlayError::Empty.into());
    }
    let directory = spec.temporary_overlay.as_deref().unwrap_or(Path::new("/"));
    let directory = reopenable(directory, Use::Read)?.into_owned();
    let page_cache = page_cache_of(spec);
    let overlay = NewOverlay::create_with(OverlayLocation::Temporary(directory), page_cache)?;
    let saved = saved.unwrap_or_default().iter();
    let saved: Result<Vec<_>, _> = saved
        .map(|path| layer_file(path, page_cache, passed))
        .collect();
    disk.with_new_overlay(overlay, &layers, &saved?)
}

/// Returns the layers in the spec of a disk, which are files or come from its disk server.
fn listed_layers(spec: &DiskSpec, passed: &PassedFiles) -> Result<Vec<LayerFile>, DiskError> {
    let layers = spec.layers.iter().map(|path| {
        let Some((server, image)) = spec.served_layer(path) else {
            return layer_file(path, page_cache_of(spec), passed);
        };
        Ok(LayerFile::Served(ServerSettings {
            socket: server.socket.clone(),
            image: image.to_owned(),
            timeout: server.timeout(),
            on_timeout: action_on(server.on_timeout),
        }))
    });
    layers.collect()
}

/// Returns the file of a layer, and opens it if the path refers to a passed file.
fn layer_file(
    path: &Path,
    page_cache: PageCache,
    passed: &PassedFiles,
) -> Result<LayerFile, DiskError> {
    let layer = passed.layer(path, page_cache);
    layer.map_err(|source| DiskError::Layer {
        path: path.to_owned(),
        source: Box::new(source.into()),
    })
}

#[cfg(test)]
mod tests {
    use kiln_test_files::{TestDirectory, unlinked_file};

    use super::*;

    /// Opens a disk whose image is passed as number 5.
    fn open_passed(spec: &DiskSpec, image: &File) -> Result<Disk, MachineError> {
        let passed = [(5, image.try_clone().unwrap().into())];
        open_base(spec, &passed.into_iter().collect())
    }

    #[test]
    fn two_vms_cannot_write_to_the_same_passed_image() {
        let directory = TestDirectory::new("passed-image");
        let path = directory.join("image");
        std::fs::write(&path, vec![0; 1 << 20]).unwrap();
        let image = File::options().read(true).write(true).open(path);
        let image = image.unwrap();
        let spec = DiskSpec::new("/dev/fd/5");
        let first = open_passed(&spec, &image).unwrap();
        let refused = open_passed(&spec, &image).unwrap_err();
        assert!(refused.to_string().contains("in use"), "{refused}");
        drop(first);
        open_passed(&spec, &image).unwrap();
    }

    #[test]
    fn a_removed_image_can_be_passed() {
        let image = unlinked_file(&vec![0; 1 << 20]);
        open_passed(&DiskSpec::new("/dev/fd/5"), &image).unwrap();
    }
}
