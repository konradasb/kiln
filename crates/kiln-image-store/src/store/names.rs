//! The names of the images in the store.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use kiln_oci_image::{Digest, ImageReference};

use super::record::DiskName;
use super::write_document;
use crate::error::StoreError;

/// The file with the names.
pub(super) const FILE: &str = "names.json";

/// The algorithm in the text of a digest, which users can leave out.
const ALGORITHM: &str = "sha256:";

/// The names of the images. A name belongs to one image, and an image can have several names.
#[derive(Debug, Default)]
pub(super) struct Names(BTreeMap<ImageReference, Digest>);

impl Names {
    /// Reads the names. Without a file, there are none.
    pub(super) fn read(directory: &Path) -> Result<Self, StoreError> {
        let path = directory.join(FILE);
        let content = match fs::read(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(StoreError::about(&path)(error)),
        };
        let names = serde_json::from_slice(&content);
        names
            .map(Self)
            .map_err(|source| StoreError::Names { path, source })
    }

    /// Replaces the file. The caller has locked the store.
    pub(super) fn write(&self, directory: &Path) -> Result<(), StoreError> {
        write_document(&directory.join(FILE), &self.0)
    }

    /// Gives names to an image, which other images then lose.
    pub(super) fn add(&mut self, names: &[ImageReference], digest: Digest) {
        self.0
            .extend(names.iter().map(|name| (name.clone(), digest)));
    }

    /// Returns the names of all images, each list sorted.
    pub(super) fn by_digest(&self) -> HashMap<Digest, Vec<ImageReference>> {
        let mut names: HashMap<_, Vec<_>> = HashMap::new();
        for (name, digest) in &self.0 {
            names.entry(*digest).or_default().push(name.clone());
        }
        names
    }

    /// Returns the names of an image, sorted.
    pub(super) fn of(&self, digest: &Digest) -> Vec<ImageReference> {
        let names = self.0.iter().filter(|(_, other)| *other == digest);
        names.map(|(name, _)| name.clone()).collect()
    }

    /// Returns the digest of the image with a name, a digest or the start of a digest. As in
    /// Docker, a name takes precedence over the start of a digest, but not over a complete one.
    pub(super) fn resolve(&self, name: &str, disks: &[DiskName]) -> Result<Digest, StoreError> {
        let is_digest = name.parse::<Digest>().is_ok();
        let reference = name.parse().ok().filter(|_| !is_digest);
        let named = reference.and_then(|name| self.0.get(&name));
        if let Some(digest) = named
            && disks.iter().any(|disk| disk.digest == *digest)
        {
            return Ok(*digest);
        }
        let not_found = || StoreError::NotFound(name.to_owned());
        let start = name.strip_prefix(ALGORITHM).unwrap_or(name);
        if start.is_empty() {
            return Err(not_found());
        }
        let matching = disks.iter().map(|disk| disk.digest);
        let mut matching: Vec<_> = matching
            .filter(|digest| digest.digits().starts_with(start))
            .collect();
        matching.sort_unstable();
        // An image can have disks in several versions of the format.
        matching.dedup();
        match matching.as_slice() {
            [digest] => Ok(*digest),
            [] => Err(not_found()),
            _ => Err(StoreError::Ambiguous(name.to_owned())),
        }
    }

    /// Removes a name if the image also has others. Returns whether it did.
    pub(super) fn remove_one_of_several(&mut self, name: &str, digest: &Digest) -> bool {
        let Ok(name) = name.parse() else {
            return false;
        };
        let is_one_of_several = self.0.get(&name) == Some(digest) && self.of(digest).len() > 1;
        if is_one_of_several {
            self.0.remove(&name);
        }
        is_one_of_several
    }

    /// Removes all names of an image.
    pub(super) fn remove_all(&mut self, digest: &Digest) {
        self.0.retain(|_, other| other != digest);
    }
}
