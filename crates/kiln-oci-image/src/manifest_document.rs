//! A document that a registry returns for a name or a digest: a manifest, or an index of manifests.

use serde::Deserialize;

use crate::architecture::Architecture;
use crate::digest::Digest;
use crate::documents::{Descriptor, MediaType};
use crate::error::ImageError;
use crate::image::{parse, select_platform};

/// What to download after a document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManifestDocument {
    /// The document is an index. The digest is that of the document for the architecture, which can be
    /// another index.
    Index(Digest),
    /// The document is the manifest of an image. The digest is that of the configuration.
    Manifest(Digest),
}

/// The fields that distinguish the documents.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    /// The type of the document. OCI does not require it.
    #[serde(default)]
    media_type: String,
    /// The content of an index.
    manifests: Option<Vec<Descriptor>>,
    /// The configuration in a manifest.
    config: Option<Descriptor>,
}

impl ManifestDocument {
    /// Reads a document. The caller has verified its digest, if it is known.
    ///
    /// # Errors
    ///
    /// Fails if the document is neither an index nor a manifest, or if an index has no image for the
    /// architecture.
    pub fn read(content: &[u8], architecture: Architecture) -> Result<Self, ImageError> {
        let document = parse::<Document>(content, "manifest")?;
        match (document.manifests, document.config) {
            (Some(manifests), None) => {
                let selected = select_platform(manifests, architecture)?;
                match selected.kind() {
                    MediaType::Index | MediaType::Manifest => Ok(Self::Index(selected.digest)),
                    _ => Err(ImageError::MediaType(selected.media_type)),
                }
            }
            (None, Some(configuration)) => Ok(Self::Manifest(configuration.digest)),
            // A document with both would be another image for another program. The oldest format of Docker
            // has neither.
            _ => Err(ImageError::MediaType(document.media_type)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a descriptor.
    fn descriptor(media_type: &str, digest: Digest, architecture: &str) -> String {
        format!(
            r#"{{"mediaType":"application/vnd.oci.image.{media_type}.v1+json","digest":"{digest}",
                "size":1,"platform":{{"os":"linux","architecture":"{architecture}"}}}}"#
        )
    }

    #[test]
    fn an_index_leads_to_the_manifest_for_the_architecture() {
        let (one, other) = (Digest::of(b"one"), Digest::of(b"other"));
        let index = format!(
            r#"{{"manifests":[{},{}]}}"#,
            descriptor("manifest", one, "amd64"),
            descriptor("index", other, "arm64"),
        );
        for (architecture, digest) in [(Architecture::Amd64, one), (Architecture::Arm64, other)] {
            let document = ManifestDocument::read(index.as_bytes(), architecture).unwrap();
            assert_eq!(document, ManifestDocument::Index(digest));
        }
        let index = format!(
            r#"{{"manifests":[{}]}}"#,
            descriptor("manifest", one, "s390x")
        );
        let error = ManifestDocument::read(index.as_bytes(), Architecture::Amd64).unwrap_err();
        assert!(
            matches!(error, ImageError::Platform { .. }) && error.to_string().contains("s390x"),
            "{error}"
        );
    }

    #[test]
    fn a_manifest_leads_to_its_configuration() {
        let digest = Digest::of(b"configuration");
        let configuration = descriptor("config", digest, "amd64");
        let manifest = format!(r#"{{"config":{configuration},"layers":[]}}"#);
        let document = ManifestDocument::read(manifest.as_bytes(), Architecture::Amd64).unwrap();
        assert_eq!(document, ManifestDocument::Manifest(digest));
    }

    #[test]
    fn a_document_that_is_both_or_neither_is_refused() {
        let configuration = descriptor("config", Digest::of(b""), "amd64");
        let both = format!(r#"{{"config":{configuration},"manifests":[],"layers":[]}}"#);
        let oldest = r#"{"schemaVersion":1,"fsLayers":[]}"#.to_owned();
        for document in [both, oldest] {
            let result = ManifestDocument::read(document.as_bytes(), Architecture::Amd64);
            assert!(
                matches!(result, Err(ImageError::MediaType(_))),
                "{result:?}"
            );
        }
    }
}
