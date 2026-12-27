//! A tar archive with images: an OCI layout, or the output of `docker save`.
//!
//! The archive is read once to find the positions of its files. The parts of an image are then read
//! directly from these positions, without temporary files.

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
use crate::limits::{MAX_ARCHIVE_FILES, MAX_PATH_LENGTH};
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
                EntryKind::SymbolicLink(target) => {
                    let directory = path.iter().rposition(|byte| *byte == b'/');
                    let directory = directory.and_then(|end| path.get(..end));
                    let target = join(directory.unwrap_or_default(), &target);
                    members.links.insert(path, target);
                }
                EntryKind::HardLink(target) => {
                    members.links.insert(path, join(b"", &target));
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

/// An image in an archive of `docker save`.
#[derive(Debug)]
struct DockerImage {
    /// The names.
    names: Vec<String>,
    /// The image.
    image: Image,
}

/// The images in an archive.
#[derive(Debug)]
enum Contents {
    /// The index of an OCI layout.
    Layout(Vec<u8>),
    /// The images from `docker save`.
    Docker(Vec<DockerImage>),
}

/// A tar archive with images.
#[derive(Debug)]
pub struct ImageArchive {
    /// The parts of the images.
    blobs: HashMap<Digest, FilePart>,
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
                blobs: layout_blobs(&members),
                contents: Contents::Layout(index),
            });
        }
        let manifest = members.file(DOCKER_MANIFEST_NAME);
        let manifest = manifest.ok_or(ImageError::NoImage)?;
        let manifest = read_limited(manifest.clone(), "manifest")?;
        let mut blobs = HashMap::new();
        let images = parse::<Vec<DockerManifest>>(&manifest, "manifest")?
            .into_iter()
            .map(|image| docker_image(image, &members, &mut blobs))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            blobs,
            contents: Contents::Docker(images),
        })
    }

    /// Finds an image.
    ///
    /// # Errors
    ///
    /// Fails if the archive does not contain such an image.
    pub fn image(&self, selection: &Selection) -> Result<Image, ImageError> {
        let images = match &self.contents {
            Contents::Layout(index) => return Image::from_index(index, self, selection),
            Contents::Docker(images) => images,
        };
        let names = || images.iter().flat_map(|image| image.names.iter().cloned());
        let image = match (&selection.name, images.as_slice()) {
            (Some(name), _) => images
                .iter()
                .find(|image| image.names.iter().any(|other| is_same_name(other, name)))
                .ok_or_else(|| ImageError::NoSuchImage {
                    name: name.clone(),
                    available: names().collect(),
                })?,
            (None, []) => return Err(ImageError::NoImage),
            (None, [image]) => image,
            (None, _) => return Err(ImageError::SeveralImages(names().collect())),
        };
        image.image.check_architecture(selection.architecture)?;
        Ok(image.image.clone())
    }
}

impl BlobSource for ImageArchive {
    type Reader = FilePart;

    fn open(&self, digest: &Digest) -> io::Result<FilePart> {
        let part = self.blobs.get(digest);
        Ok(part.ok_or(io::ErrorKind::NotFound)?.clone())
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

/// Reads an image from `docker save`, and adds its layers to `blobs`. Their digests are only in the
/// configuration.
fn docker_image(
    manifest: DockerManifest,
    members: &Members,
    blobs: &mut HashMap<Digest, FilePart>,
) -> Result<DockerImage, ImageError> {
    let configuration = members.required_file(&manifest.config)?.clone();
    let configuration = read_limited(configuration, "configuration")?;
    let digest = Digest::of(&configuration);
    let configuration = parse::<ConfigurationDocument>(&configuration, "configuration")?;
    let layers = &configuration.rootfs.diff_ids;
    if layers.len() != manifest.layers.len() {
        return Err(ImageError::LayerCount {
            layers: manifest.layers.len(),
            digests: layers.len(),
        });
    }
    for (digest, path) in layers.iter().zip(&manifest.layers) {
        blobs.insert(*digest, members.required_file(path)?.clone());
    }
    let names = manifest.repo_tags.unwrap_or_default();
    let references = names.iter().filter_map(|name| name.parse().ok()).collect();
    let image = Image::from_docker_configuration(digest, configuration)?;
    Ok(DockerImage {
        names: names
            .iter()
            .map(|name| name.escape_debug().to_string())
            .collect(),
        image: image.with_names(references),
    })
}
