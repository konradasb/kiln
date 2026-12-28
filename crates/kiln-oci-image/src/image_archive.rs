//! A tar archive with images: an OCI layout, or the output of `docker save`.
//!
//! The archive is read once to find the positions of its files. The parts of an image are then read
//! directly from these positions, without temporary files.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::FileExt;
use std::sync::Arc;

use kiln_units::ByteSize;

use crate::blob_source::{BlobSource, read_limited};
use crate::digest::Digest;
use crate::documents::{ConfigurationDocument, DockerManifest};
use crate::error::ImageError;
use crate::image::{Image, Selection, is_same_name, parse};
use crate::layout_directory::{BLOB_DIRECTORY, INDEX_NAME};
use crate::limits::{MAX_ARCHIVE_FILES, MAX_ARCHIVE_IMAGES, MAX_ARCHIVE_PATHS, MAX_PATH_LENGTH};
use crate::tar::{EntryKind, Skip, TarReader};

/// The name of the list of images in an archive of `docker save`.
const DOCKER_MANIFEST_NAME: &str = "manifest.json";

/// The maximum number of links from a path to a file.
const MAX_LINKS: usize = 8;

/// A part of a file.
#[derive(Clone, Debug)]
pub struct FilePart {
    /// The file.
    file: Arc<File>,
    /// The position of the next byte.
    position: u64,
    /// The end of the part.
    end: u64,
}

impl FilePart {
    /// Returns the first `size` bytes of a file.
    #[must_use]
    pub fn whole(file: File, size: ByteSize) -> Self {
        Self {
            file: Arc::new(file),
            position: 0,
            end: size.as_u64(),
        }
    }
}

impl Read for FilePart {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let rest = ByteSize::from_bytes(self.end.saturating_sub(self.position)).as_usize();
        let length = bytes.len().min(rest);
        let bytes = bytes.get_mut(..length).unwrap_or_default();
        if bytes.is_empty() {
            return Ok(0);
        }
        let count = self.file.read_at(bytes, self.position)?;
        if count == 0 {
            // The file is smaller than its archive specifies.
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let count_read = ByteSize::from_usize(count).as_u64();
        self.position = self.position.saturating_add(count_read);
        Ok(count)
    }
}

impl AsFd for FilePart {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

impl Skip for FilePart {
    fn skip(&mut self, count: u64) -> io::Result<()> {
        let position = self.position.checked_add(count);
        let position = position.filter(|position| *position <= self.end);
        self.position = position.ok_or(io::ErrorKind::UnexpectedEof)?;
        Ok(())
    }
}

/// The files in an archive.
#[derive(Debug, Default)]
struct Members {
    /// The files, by their paths.
    files: BTreeMap<Vec<u8>, FilePart>,
    /// The targets of symbolic and hard links. Older versions of Docker store a layer that occurs
    /// twice as a link.
    links: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl Members {
    /// Reads the headers of an archive.
    fn read(archive: FilePart) -> Result<Self, ImageError> {
        let mut members = Self::default();
        let mut path_bytes_left = MAX_ARCHIVE_PATHS.as_usize();
        let mut reader = TarReader::new(archive);
        while let Some(entry) = reader.next_entry().map_err(ImageError::Archive)? {
            if members.files.len().saturating_add(members.links.len()) >= MAX_ARCHIVE_FILES {
                return Err(ImageError::ArchiveFiles);
            }
            // The files of an image have short paths, and long ones would need much memory.
            let target = match &entry.kind {
                EntryKind::SymbolicLink(target) | EntryKind::HardLink(target) => target.len(),
                _ => 0,
            };
            if entry.path.len().max(target) > MAX_PATH_LENGTH {
                continue;
            }
            let path = join(b"", &entry.path);
            let target = match &entry.kind {
                EntryKind::SymbolicLink(target) => {
                    let directory = path.iter().rposition(|byte| *byte == b'/');
                    let directory = directory.and_then(|end| path.get(..end));
                    join(directory.unwrap_or_default(), target)
                }
                EntryKind::HardLink(target) => join(b"", target),
                _ => Vec::new(),
            };
            path_bytes_left = path_bytes_left
                .checked_sub(path.len())
                .and_then(|left| left.checked_sub(target.len()))
                .ok_or(ImageError::ArchivePaths)?;
            match entry.kind {
                // No tool stores a part of an image as a sparse file, and its content would not be
                // contiguous.
                EntryKind::File(map) if map.segments().len() <= 1 => {
                    let start = reader.source();
                    let end = start.position.saturating_add(map.size());
                    let part = FilePart {
                        end: end.min(start.end),
                        ..start.clone()
                    };
                    members.files.insert(path, part);
                }
                EntryKind::SymbolicLink(_) | EntryKind::HardLink(_) => {
                    members.links.insert(path, target);
                }
                _ => {}
            }
        }
        Ok(members)
    }

    /// Returns a file.
    fn file(&self, path: &str) -> Option<&FilePart> {
        let mut path = &join(b"", path.as_bytes());
        for _ in 0..MAX_LINKS {
            if let Some(file) = self.files.get(path) {
                return Some(file);
            }
            path = self.links.get(path)?;
        }
        None
    }

    /// Returns a file that must exist.
    fn required_file(&self, path: &str) -> Result<&FilePart, ImageError> {
        let missing = || ImageError::Missing(format!("`{}`", path.escape_debug()));
        self.file(path).ok_or_else(missing)
    }
}

/// Appends a path to a directory, and removes `.` and `..`.
fn join(directory: &[u8], path: &[u8]) -> Vec<u8> {
    let mut names: Vec<&[u8]> = Vec::new();
    for part in [directory, path] {
        for name in part.split(|byte| *byte == b'/') {
            match name {
                b"" | b"." => {}
                b".." => {
                    names.pop();
                }
                _ => names.push(name),
            }
        }
    }
    names.join(&b'/')
}

/// The images in an archive.
#[derive(Debug)]
enum Contents {
    /// The index of an OCI layout.
    Layout(Vec<u8>),
    /// The images from `docker save`.
    Docker {
        /// The paths of their parts.
        manifests: Vec<DockerManifest>,
        /// The files at these paths.
        members: Members,
    },
}

/// A tar archive with images.
#[derive(Debug)]
pub struct ImageArchive {
    /// The parts of the images. An archive of `docker save` contains digests only in the
    /// configurations, so these are the layers of the images that were selected so far. No borrow
    /// outlives a statement.
    blobs: RefCell<HashMap<Digest, FilePart>>,
    /// The images.
    contents: Contents,
}

impl ImageArchive {
    /// Reads the table of contents of an archive. The file must support reads at any position.
    ///
    /// # Errors
    ///
    /// Fails if the file is not an archive with images.
    pub fn read(file: File) -> Result<Self, ImageError> {
        let unreadable = |source| ImageError::Read {
            part: "the archive".to_owned(),
            source,
        };
        let size = file.metadata().map_err(unreadable)?.len();
        let archive = FilePart {
            file: Arc::new(file),
            position: 0,
            end: size,
        };
        let mut start = Vec::new();
        let magic = archive.clone().take(4).read_to_end(&mut start);
        magic.map_err(unreadable)?;
        if crate::compression::is_compressed(&start) {
            return Err(ImageError::CompressedArchive);
        }
        let members = Members::read(archive)?;
        // Recent versions of Docker write both formats.
        if let Some(index) = members.file(INDEX_NAME) {
            let index = read_limited(index.clone(), "index")?;
            return Ok(Self {
                blobs: RefCell::new(layout_blobs(&members)),
                contents: Contents::Layout(index),
            });
        }
        let manifest = members.file(DOCKER_MANIFEST_NAME);
        let manifest = manifest.ok_or(ImageError::NoImage)?;
        let manifest = read_limited(manifest.clone(), "manifest")?;
        let manifests = parse::<Vec<DockerManifest>>(&manifest, "manifest")?;
        if manifests.len() > MAX_ARCHIVE_IMAGES {
            return Err(ImageError::ArchiveImages);
        }
        Ok(Self {
            blobs: RefCell::default(),
            contents: Contents::Docker { manifests, members },
        })
    }

    /// Finds an image. Its layers can be opened afterwards.
    ///
    /// # Errors
    ///
    /// Fails if the archive does not contain such an image, or if the image is invalid or
    /// incomplete.
    pub fn image(&self, selection: &Selection) -> Result<Image, ImageError> {
        let (manifests, members) = match &self.contents {
            Contents::Layout(index) => return Image::from_index(index, self, selection),
            Contents::Docker { manifests, members } => (manifests, members),
        };
        // A configuration can have several megabytes, so only that of the selected image is read.
        let manifest = select_manifest(manifests, selection)?;
        let (image, layers) = docker_image(manifest, members)?;
        image.check_architecture(selection.architecture)?;
        self.blobs.borrow_mut().extend(layers);
        Ok(image)
    }
}

impl BlobSource for ImageArchive {
    type Reader = FilePart;

    fn open(&self, digest: &Digest) -> io::Result<FilePart> {
        let part = self.blobs.borrow().get(digest).cloned();
        Ok(part.ok_or(io::ErrorKind::NotFound)?)
    }
}

/// Returns the parts in an OCI layout.
fn layout_blobs(members: &Members) -> HashMap<Digest, FilePart> {
    let files = members.files.iter().filter_map(|(path, part)| {
        let digits = path.strip_prefix(BLOB_DIRECTORY.as_bytes())?;
        let digest = Digest::from_digits(digits.strip_prefix(b"/")?)?;
        Some((digest, part.clone()))
    });
    files.collect()
}

/// Returns the manifest with the selected name, or the only one.
fn select_manifest<'manifests>(
    manifests: &'manifests [DockerManifest],
    selection: &Selection,
) -> Result<&'manifests DockerManifest, ImageError> {
    let names = || {
        let names = manifests.iter().flat_map(DockerManifest::names);
        names.map(|name| name.escape_debug().to_string()).collect()
    };
    match (&selection.name, manifests) {
        (Some(name), _) => manifests
            .iter()
            .find(|manifest| manifest.names().any(|other| is_same_name(other, name)))
            .ok_or_else(|| ImageError::NoSuchImage {
                name: name.clone(),
                available: names(),
            }),
        (None, []) => Err(ImageError::NoImage),
        (None, [manifest]) => Ok(manifest),
        (None, _) => Err(ImageError::SeveralImages(names())),
    }
}

/// Reads an image from `docker save`. Returns it with its layers, whose digests are only in the
/// configuration.
fn docker_image(
    manifest: &DockerManifest,
    members: &Members,
) -> Result<(Image, Vec<(Digest, FilePart)>), ImageError> {
    let configuration = members.required_file(&manifest.config)?.clone();
    let configuration = read_limited(configuration, "configuration")?;
    let digest = Digest::of(&configuration);
    let configuration = parse::<ConfigurationDocument>(&configuration, "configuration")?;
    let digests = configuration.rootfs.diff_ids.len();
    if digests != manifest.layers.len() {
        return Err(ImageError::LayerCount {
            layers: manifest.layers.len(),
            digests,
        });
    }
    let references = manifest.names().filter_map(|name| name.parse().ok());
    let image = Image::from_docker_configuration(digest, configuration)?;
    let image = image.with_names(references.collect());
    let layers = image.layer_digests().zip(&manifest.layers);
    let layers = layers
        .map(|(digest, path)| Ok((*digest, members.required_file(path)?.clone())))
        .collect::<Result<_, ImageError>>()?;
    Ok((image, layers))
}
