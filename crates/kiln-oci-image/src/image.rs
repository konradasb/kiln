//! An image: its configuration, and the digests of its layers.

mod selection;

use std::collections::BTreeMap;

use kiln_units::ByteSize;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::architecture::Architecture;
use crate::blob_source::{self, BlobSource, read_document};
use crate::digest::Digest;
use crate::documents::{
    ConfigurationDocument, Index, Manifest, MediaType, Platform, ProcessDocument,
};
use crate::error::ImageError;
use crate::limits::MAX_LAYERS;
use crate::reference::ImageReference;
pub use selection::Selection;
use selection::{check_only_image, display, references, select_name};
pub(crate) use selection::{is_same_name, select_platform};

/// The maximum number of indexes between a layout and a manifest. Docker writes two.
const MAX_INDEX_DEPTH: usize = 4;

/// The operating system of all guests.
const OPERATING_SYSTEM: &str = "linux";

/// The settings with which the author of an image wants its program to run.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ImageConfiguration {
    /// The start of the command. It is empty if the image has none.
    pub entrypoint: Vec<String>,
    /// The end of the command, or the whole command if there is no entrypoint.
    pub command: Vec<String>,
    /// The environment variables, in the form `NAME=VALUE`.
    pub environment: Vec<String>,
    /// The user and optionally the group, as names or IDs, such as `1000:1000`. It is empty for the
    /// superuser.
    pub user: String,
    /// The working directory. It is empty for the root directory.
    pub working_directory: String,
    /// The signal that stops the program, such as `SIGQUIT` or `3`.
    pub stop_signal: Option<String>,
    /// The ports on which the program listens, such as `80/tcp`.
    pub exposed_ports: Vec<String>,
    /// The directories for data that should outlive a container.
    pub volumes: Vec<String>,
    /// Further properties.
    pub labels: BTreeMap<String, String>,
}

impl From<ProcessDocument> for ImageConfiguration {
    fn from(document: ProcessDocument) -> Self {
        let keys = |set: Option<serde_json::Map<String, serde_json::Value>>| {
            set.unwrap_or_default()
                .into_iter()
                .map(|(key, _)| key)
                .collect()
        };
        Self {
            entrypoint: document.entrypoint.unwrap_or_default(),
            command: document.cmd.unwrap_or_default(),
            environment: document.env.unwrap_or_default(),
            user: document.user.unwrap_or_default(),
            working_directory: document.working_dir.unwrap_or_default(),
            stop_signal: document.stop_signal.filter(|signal| !signal.is_empty()),
            exposed_ports: keys(document.exposed_ports),
            volumes: keys(document.volumes),
            labels: document.labels.unwrap_or_default(),
        }
    }
}

/// What the digest of a layer identifies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DigestScope {
    /// The file with the layer, which can be compressed.
    File,
    /// The archive in the file, without compression.
    Archive,
}

/// A layer of an image.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layer {
    /// The digest.
    pub(crate) digest: Digest,
    /// What the digest identifies.
    pub(crate) scope: DigestScope,
    /// The size of the file in bytes, or zero if it is unknown.
    pub(crate) size: u64,
}

/// An image, without the content of its layers.
#[derive(Clone, Debug)]
pub struct Image {
    /// The digest.
    digest: Digest,
    /// The names in the directory or the archive.
    names: Vec<ImageReference>,
    /// The digests of the documents that led to the image, such as an index of several platforms.
    origins: Vec<Digest>,
    /// The platform in the configuration.
    platform: Platform,
    /// The settings of the program.
    configuration: ImageConfiguration,
    /// The layers, from the lowest to the highest.
    layers: Vec<Layer>,
}

impl Image {
    /// Finds an image with an index, which is not verified itself. All other documents are read
    /// from `source`, and have the digest that the index specifies.
    ///
    /// # Errors
    ///
    /// Fails if the index does not lead to an image for the architecture, or if a document is
    /// invalid or missing.
    pub(crate) fn from_index(
        index: &[u8],
        source: &impl BlobSource,
        selection: &Selection,
    ) -> Result<Self, ImageError> {
        let index = parse::<Index>(index, "index")?;
        let mut candidates = index.manifests;
        candidates.retain(|manifest| !manifest.is_attestation());
        let selected = select_name(candidates, selection)?;
        let mut descriptor = select_platform(selected.clone(), selection.architecture)?;
        check_only_image(&selected, &descriptor, selection.architecture)?;
        let names = references(&selected, &descriptor);
        let mut origins = Vec::new();
        for _ in 0..MAX_INDEX_DEPTH {
            match descriptor.kind() {
                MediaType::Manifest => {
                    let manifest = read_document(source, &descriptor.digest, "manifest")?;
                    let image = Self::from_manifest(&manifest, source, selection.architecture)?;
                    return Ok(Self { origins, ..image }.with_names(names));
                }
                MediaType::Index => {
                    let index = read_document(source, &descriptor.digest, "index")?;
                    origins.push(descriptor.digest);
                    let index = parse::<Index>(&index, "index")?;
                    descriptor = select_platform(index.manifests, selection.architecture)?;
                }
                _ => return Err(ImageError::MediaType(descriptor.media_type)),
            }
        }
        Err(ImageError::IndexDepth)
    }

    /// Reads an image with its manifest, whose digest the caller has verified.
    ///
    /// # Errors
    ///
    /// Fails if the manifest does not describe an image for the architecture, or if the
    /// configuration is invalid or missing.
    pub fn from_manifest(
        manifest: &[u8],
        source: &impl BlobSource,
        architecture: Architecture,
    ) -> Result<Self, ImageError> {
        let digest = Digest::of(manifest);
        let manifest = parse::<Manifest>(manifest, "manifest")?;
        if manifest.config.kind() != MediaType::Configuration {
            return Err(ImageError::MediaType(manifest.config.media_type));
        }
        let configuration = read_document(source, &manifest.config.digest, "configuration")?;
        let configuration = parse::<ConfigurationDocument>(&configuration, "configuration")?;
        let digests = configuration.rootfs.diff_ids.len();
        if digests != manifest.layers.len() {
            return Err(ImageError::LayerCount {
                layers: manifest.layers.len(),
                digests,
            });
        }
        let mut layers = Vec::new();
        for layer in manifest.layers {
            if layer.kind() != MediaType::Layer {
                return Err(ImageError::MediaType(layer.media_type));
            }
            layers.push(Layer {
                digest: layer.digest,
                scope: DigestScope::File,
                size: layer.size,
            });
        }
        let image = Self::new(digest, configuration, layers)?;
        image.check_architecture(architecture)?;
        Ok(image)
    }

    /// Returns an image from `docker save`, which has no manifest with digests. Docker also uses
    /// the digest of the configuration as the ID of the image.
    pub(crate) fn from_docker_configuration(
        digest: Digest,
        configuration: ConfigurationDocument,
    ) -> Result<Self, ImageError> {
        let layers = configuration.rootfs.diff_ids.iter().map(|digest| Layer {
            digest: *digest,
            scope: DigestScope::Archive,
            size: 0,
        });
        let layers = layers.collect();
        Self::new(digest, configuration, layers)
    }

    /// Returns an image, unless it has too many layers.
    fn new(
        digest: Digest,
        configuration: ConfigurationDocument,
        layers: Vec<Layer>,
    ) -> Result<Self, ImageError> {
        if layers.len() > MAX_LAYERS {
            return Err(ImageError::TooManyLayers(layers.len()));
        }
        Ok(Self {
            digest,
            names: Vec::new(),
            origins: Vec::new(),
            platform: Platform {
                architecture: configuration.architecture,
                os: configuration.os,
                variant: None,
            },
            configuration: configuration.config.unwrap_or_default().into(),
            layers,
        })
    }

    /// Fails if the image is for another architecture. Some tools leave the platform empty.
    pub(crate) fn check_architecture(&self, architecture: Architecture) -> Result<(), ImageError> {
        let Platform {
            architecture: name,
            os,
            ..
        } = &self.platform;
        let is_right = (name.is_empty() || name == architecture.name())
            && (os.is_empty() || os == OPERATING_SYSTEM);
        if is_right {
            return Ok(());
        }
        Err(ImageError::Platform {
            architecture,
            available: vec![display(&self.platform)],
        })
    }

    /// Returns the digest, which identifies the configuration and all files of the image. It is the
    /// digest of the manifest, or that of the configuration for an image from `docker save`.
    #[must_use]
    pub fn digest(&self) -> &Digest {
        &self.digest
    }

    /// Adds the names of the image, except those that belong to another image.
    pub(crate) fn with_names(self, mut names: Vec<ImageReference>) -> Self {
        names.retain(|name| self.can_have_name(name));
        Self { names, ..self }
    }

    /// Returns whether the image can have this name. A digest in a name must be that of the image,
    /// or of an index that contains it.
    #[must_use]
    pub fn can_have_name(&self, name: &ImageReference) -> bool {
        let is_known = |digest: &Digest| self.digest == *digest || self.origins.contains(digest);
        name.digest().is_none_or(is_known)
    }

    /// Returns the names that the image has in its directory or archive.
    #[must_use]
    pub fn names(&self) -> &[ImageReference] {
        &self.names
    }

    /// Opens all layers, from the lowest to the highest.
    ///
    /// # Errors
    ///
    /// Fails if a layer is missing or cannot be opened.
    pub fn open_layers<S: BlobSource>(&self, source: &S) -> Result<Vec<S::Reader>, ImageError> {
        let layers = self.layers.iter();
        layers
            .map(|layer| blob_source::open(source, &layer.digest))
            .collect()
    }

    /// Returns the settings of the program.
    #[must_use]
    pub fn configuration(&self) -> &ImageConfiguration {
        &self.configuration
    }

    /// Returns the layers, from the lowest to the highest.
    pub(crate) fn layers(&self) -> &[Layer] {
        &self.layers
    }

    /// Returns the digests and the sizes of the files with the layers, from the lowest to the
    /// highest. A size is zero if the manifest does not specify it. The size is untrusted.
    pub fn layer_files(&self) -> impl Iterator<Item = (Digest, ByteSize)> {
        let layers = self.layers.iter();
        layers.map(|layer| (layer.digest, ByteSize::from_bytes(layer.size)))
    }

    /// Returns the digests of the layers, from the lowest to the highest.
    pub fn layer_digests(&self) -> impl Iterator<Item = &Digest> {
        self.layers.iter().map(|layer| &layer.digest)
    }
}

/// Reads a document.
pub(crate) fn parse<T: DeserializeOwned>(
    content: &[u8],
    document: &'static str,
) -> Result<T, ImageError> {
    serde_json::from_slice(content).map_err(|source| ImageError::Document { document, source })
}
