//! The JSON documents of an image: indexes, manifests and configurations.
//!
//! The structures contain only the fields that Kiln uses. Other fields are ignored, as the
//! specification requires.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::digest::Digest;
use crate::reference::ImageReference;

/// The annotation with the name of an image in an OCI layout.
const NAME_ANNOTATION: &str = "org.opencontainers.image.ref.name";

/// The annotation with the complete name of an image, which containerd and Docker write.
const FULL_NAME_ANNOTATION: &str = "io.containerd.image.name";

/// The annotation of a manifest that describes another one, such as its provenance.
const REFERENCE_ANNOTATION: &str = "vnd.docker.reference.type";

/// The annotation with which cosign states what a manifest in a layout contains.
const COSIGN_ANNOTATION: &str = "kind";

/// The start of the values of this annotation.
const COSIGN_KINDS: &str = "dev.cosignproject.cosign/";

/// The values for images, after this start. Others are signatures and attestations.
const COSIGN_IMAGES: [&str; 2] = ["image", "imageIndex"];

/// The media types of an index.
const INDEX_TYPES: [&str; 2] = [
    "application/vnd.oci.image.index.v1+json",
    "application/vnd.docker.distribution.manifest.list.v2+json",
];

/// The media types of a manifest.
const MANIFEST_TYPES: [&str; 2] = [
    "application/vnd.oci.image.manifest.v1+json",
    "application/vnd.docker.distribution.manifest.v2+json",
];

/// The media types of a configuration.
const CONFIGURATION_TYPES: [&str; 2] = [
    "application/vnd.oci.image.config.v1+json",
    "application/vnd.docker.container.image.v1+json",
];

/// The starts of the media types of a layer. The rest is the compression, which Kiln detects
/// itself.
const LAYER_TYPES: [&str; 4] = [
    "application/vnd.oci.image.layer.v1.tar",
    "application/vnd.oci.image.layer.nondistributable.v1.tar",
    "application/vnd.docker.image.rootfs.diff.tar",
    "application/vnd.docker.image.rootfs.foreign.diff.tar",
];

/// The kind of content that a media type describes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MediaType {
    /// A list of manifests.
    Index,
    /// The description of one image.
    Manifest,
    /// The configuration of an image.
    Configuration,
    /// A layer.
    Layer,
    /// Something else.
    Other,
}

/// A reference to a part of an image.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Descriptor {
    /// The type of the content.
    #[serde(default)]
    pub(crate) media_type: String,
    /// The digest of the content.
    pub(crate) digest: Digest,
    /// The size of the content in bytes, or zero if it is missing.
    #[serde(default)]
    pub(crate) size: u64,
    /// The platform of an image.
    pub(crate) platform: Option<Platform>,
    /// The type of the content of a manifest that is not an image. For an image, some tools state
    /// the type of its configuration.
    #[serde(default)]
    pub(crate) artifact_type: Option<String>,
    /// Further properties.
    #[serde(default)]
    pub(crate) annotations: Option<BTreeMap<String, String>>,
}

impl Descriptor {
    /// Returns the kind of the content.
    pub(crate) fn kind(&self) -> MediaType {
        let media_type = self.media_type.as_str();
        if INDEX_TYPES.contains(&media_type) {
            MediaType::Index
        } else if MANIFEST_TYPES.contains(&media_type) {
            MediaType::Manifest
        } else if CONFIGURATION_TYPES.contains(&media_type) {
            MediaType::Configuration
        } else if LAYER_TYPES.iter().any(|start| media_type.starts_with(start))
            // The content of an encrypted layer is not an archive.
            && !media_type.ends_with("+encrypted")
        {
            MediaType::Layer
        } else {
            MediaType::Other
        }
    }

    /// Returns an annotation.
    fn annotation(&self, name: &str) -> Option<&str> {
        self.annotations.as_ref()?.get(name).map(String::as_str)
    }

    /// Returns whether the content is not an image, but for example a signature or a list of the
    /// packages of one.
    pub(crate) fn is_no_image(&self) -> bool {
        let artifact_type = self.artifact_type.as_deref().unwrap_or_default();
        let is_artifact =
            !artifact_type.is_empty() && !CONFIGURATION_TYPES.contains(&artifact_type);
        let kind = self.annotation(COSIGN_ANNOTATION);
        let kind = kind.and_then(|kind| kind.strip_prefix(COSIGN_KINDS));
        let is_signature = kind.is_some_and(|kind| !COSIGN_IMAGES.contains(&kind));
        self.annotation(REFERENCE_ANNOTATION).is_some() || is_artifact || is_signature
    }

    /// Returns the complete name of the image. The name in a layout is often only a tag.
    pub(crate) fn reference(&self) -> Option<ImageReference> {
        let layout_name = self.annotation(NAME_ANNOTATION);
        let layout_name = layout_name.filter(|name| name.contains(['/', ':']));
        let name = self.annotation(FULL_NAME_ANNOTATION).or(layout_name)?;
        name.parse().ok()
    }

    /// Returns the names of the image: the complete one, and the one in the layout.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        let names = [FULL_NAME_ANNOTATION, NAME_ANNOTATION];
        names.into_iter().filter_map(|name| self.annotation(name))
    }
}

/// The platform of an image.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Platform {
    /// The processor architecture.
    pub(crate) architecture: String,
    /// The operating system.
    pub(crate) os: String,
    /// The version of the architecture.
    pub(crate) variant: Option<String>,
}

/// A list of manifests, for several platforms or several images.
#[derive(Debug, Deserialize)]
pub(crate) struct Index {
    /// The manifests. An index can also contain other indexes.
    pub(crate) manifests: Vec<Descriptor>,
}

/// The description of one image.
#[derive(Debug, Deserialize)]
pub(crate) struct Manifest {
    /// The configuration.
    pub(crate) config: Descriptor,
    /// The layers, from the lowest to the highest.
    pub(crate) layers: Vec<Descriptor>,
}

/// An image in an archive of `docker save`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct DockerManifest {
    /// The path of the configuration in the archive.
    pub(crate) config: String,
    /// The names of the image.
    #[serde(default)]
    repo_tags: Option<Vec<String>>,
    /// The paths of the layers in the archive, from the lowest to the highest.
    pub(crate) layers: Vec<String>,
}

impl DockerManifest {
    /// Returns the names of the image.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.repo_tags.iter().flatten().map(String::as_str)
    }
}

/// The configuration of an image.
#[derive(Debug, Deserialize)]
pub(crate) struct ConfigurationDocument {
    /// The processor architecture.
    #[serde(default)]
    pub(crate) architecture: String,
    /// The operating system.
    #[serde(default)]
    pub(crate) os: String,
    /// The settings of the process.
    #[serde(default)]
    pub(crate) config: Option<ProcessDocument>,
    /// The content of the layers.
    pub(crate) rootfs: LayerDigests,
}

/// The digests of the layers without compression.
#[derive(Debug, Deserialize)]
pub(crate) struct LayerDigests {
    /// The digests, from the lowest layer to the highest.
    #[serde(default)]
    pub(crate) diff_ids: Vec<Digest>,
}

/// An object whose keys are the elements of a set. The values are empty objects.
type Set = serde_json::Map<String, serde_json::Value>;

/// The settings of the process in an image. Tools write `null` for a missing value.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub(crate) struct ProcessDocument {
    /// The user, and optionally the group.
    pub(crate) user: Option<String>,
    /// The ports on which the program listens.
    pub(crate) exposed_ports: Option<Set>,
    /// The environment variables, in the form `NAME=VALUE`.
    pub(crate) env: Option<Vec<String>>,
    /// The start of the command.
    pub(crate) entrypoint: Option<Vec<String>>,
    /// The end of the command, which a user can replace.
    pub(crate) cmd: Option<Vec<String>>,
    /// The directories for data that should outlive a container.
    pub(crate) volumes: Option<Set>,
    /// The working directory.
    pub(crate) working_dir: Option<String>,
    /// Further properties.
    pub(crate) labels: Option<BTreeMap<String, String>>,
    /// The signal that stops the program.
    pub(crate) stop_signal: Option<String>,
}
