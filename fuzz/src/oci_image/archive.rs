//! Archives with container images, in the format of `docker save` or as an OCI layout.

use std::collections::BTreeMap;
use std::iter;

use arbitrary::Arbitrary;
use kiln_oci_image::verification::{ArchiveWriter, Header, MemoryImage};
use kiln_oci_image::{Architecture, Digest, Selection};
use serde_json::{Value, json};

use super::Change;

/// The names of images. The first two are the same name in a short and a complete form.
const NAMES: [&str; 4] = ["a", "docker.io/library/a:latest", "example.com/b:1", "/"];

/// An archive with at least one image.
#[derive(Arbitrary, Debug)]
pub(super) struct Archive<'data> {
    /// The format.
    format: Format,
    /// The first image.
    first: ArchivedImage,
    /// The other images.
    others: Vec<ArchivedImage>,
    /// The name of the wanted image.
    wanted: Option<Name>,
    /// The number of further list entries for the last image.
    copies: Option<u16>,
    /// The modifications of the archive.
    pub(super) changes: Vec<Change<'data>>,
}

/// The format of an archive.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Format {
    /// The format of `docker save`.
    Docker,
    /// An OCI layout.
    Layout,
}

/// An image in an archive.
#[derive(Arbitrary, Clone, Copy, Debug)]
struct ArchivedImage {
    /// The name.
    name: Option<Name>,
    /// The number of layers at the top that this image lacks.
    missing_layers: u8,
    /// The number of nested indexes between the layout and the manifest. Kiln permits three.
    index_depth: u8,
    /// The platform in the index.
    platform: Option<ListedPlatform>,
    /// Whether the entry describes another image.
    is_attestation: bool,
}

/// The index of a name in [`NAMES`].
#[derive(Arbitrary, Clone, Copy, Debug)]
struct Name(u8);

impl Name {
    /// Returns the name.
    fn text(self) -> &'static str {
        NAMES[usize::from(self.0) % NAMES.len()]
    }
}

/// The platform of an image in an index.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum ListedPlatform {
    /// The platform of the guest.
    Guest,
    /// The architecture of the guest, with a variant that requires more features.
    Variant,
    /// Another platform.
    Other,
}

/// The files of an archive, by their paths.
type Files = BTreeMap<String, Vec<u8>>;

impl Archive<'_> {
    /// Returns the choice of the wanted image.
    pub(super) fn selection(&self) -> Selection {
        Selection {
            name: self.wanted.map(|name| name.text().to_owned()),
            ..Selection::default()
        }
    }

    /// Returns the archive without the modifications. All images use the same layers.
    pub(super) fn bytes(&self, layers: &[Vec<u8>]) -> Vec<u8> {
        let mut files = Files::new();
        let mut entries = Vec::new();
        for image in iter::once(&self.first).chain(&self.others) {
            let count = layers
                .len()
                .saturating_sub(usize::from(image.missing_layers));
            let entry = match self.format {
                Format::Docker => image.add_to_docker(&layers[..count], &mut files),
                Format::Layout => image.add_to_layout(&layers[..count], &mut files),
            };
            entries.push(entry.to_string());
        }
        let repeated = entries.last().unwrap().clone();
        entries.extend(iter::repeat_n(repeated, self.copies.unwrap_or(0).into()));
        let entries = entries.join(",");
        let (path, list) = match self.format {
            Format::Docker => ("manifest.json", format!("[{entries}]")),
            Format::Layout => ("index.json", format!(r#"{{"manifests":[{entries}]}}"#)),
        };
        files.insert(path.to_owned(), list.into_bytes());
        let mut writer = ArchiveWriter::default();
        for (path, content) in &files {
            let header = Header {
                path: path.as_bytes(),
                ..Header::default()
            };
            writer.add(&header, content);
        }
        writer.finish()
    }
}

impl ArchivedImage {
    /// Adds the files of the image to an archive of `docker save`, and returns its list entry.
    fn add_to_docker(self, layers: &[Vec<u8>], files: &mut Files) -> Value {
        let mut paths = Vec::new();
        for (number, layer) in layers.iter().enumerate() {
            let path = format!("{number}/layer.tar");
            files.insert(path.clone(), layer.clone());
            paths.push(path);
        }
        let digests = layers.iter().map(|layer| Digest::of(layer).to_string());
        let configuration = json!({
            "architecture": Architecture::HOST.name(),
            "os": "linux",
            "rootfs": { "diff_ids": digests.collect::<Vec<_>>() },
        });
        let configuration_path = format!("{}.json", layers.len());
        files.insert(
            configuration_path.clone(),
            configuration.to_string().into_bytes(),
        );
        json!({
            "Config": configuration_path,
            "RepoTags": self.name.map(|name| [name.text()]),
            "Layers": paths,
        })
    }

    /// Adds the files of the image to an OCI layout, and returns its list entry.
    fn add_to_layout(self, layers: &[Vec<u8>], files: &mut Files) -> Value {
        let mut add = |content: Vec<u8>| {
            let digest = Digest::of(&content);
            files.insert(format!("blobs/sha256/{}", digest.digits()), content);
            digest.to_string()
        };
        let image = MemoryImage::new(layers);
        for content in image.blobs.into_values() {
            add(content);
        }
        let mut entry = json!({
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": add(image.manifest),
        });
        for _ in 0..self.index_depth % 6 {
            let index = json!({ "manifests": [entry] });
            entry = json!({
                "mediaType": "application/vnd.oci.image.index.v1+json",
                "digest": add(index.to_string().into_bytes()),
            });
        }
        let mut annotations = serde_json::Map::new();
        if let Some(name) = self.name {
            annotations.insert("io.containerd.image.name".to_owned(), name.text().into());
        }
        if self.is_attestation {
            annotations.insert("vnd.docker.reference.type".to_owned(), "a".into());
        }
        entry["annotations"] = annotations.into();
        let guest = Architecture::HOST.name();
        entry["platform"] = match self.platform {
            None => Value::Null,
            Some(ListedPlatform::Guest) => json!({ "architecture": guest, "os": "linux" }),
            Some(ListedPlatform::Variant) => {
                json!({ "architecture": guest, "os": "linux", "variant": "v9" })
            }
            Some(ListedPlatform::Other) => json!({ "architecture": "other", "os": "linux" }),
        };
        entry
    }
}

#[cfg(test)]
mod tests {
    use super::super::open;
    use super::*;

    /// Returns an image with this name.
    fn image(name: u8) -> ArchivedImage {
        ArchivedImage {
            name: Some(Name(name)),
            missing_layers: name,
            index_depth: 0,
            platform: None,
            is_attestation: false,
        }
    }

    /// Returns an archive with images named `a` and `example.com/b:1`.
    fn archive(format: Format) -> Archive<'static> {
        Archive {
            format,
            first: image(0),
            others: vec![image(2)],
            wanted: Some(Name(2)),
            copies: None,
            changes: Vec::new(),
        }
    }

    /// The layers of the first image. The second image has only the first of them.
    fn layers() -> Vec<Vec<u8>> {
        (0..3).map(|number| vec![number; 10]).collect()
    }

    #[test]
    fn the_wanted_image_is_found_in_both_formats() {
        for format in [Format::Docker, Format::Layout] {
            let archive = archive(format);
            let opened = open(&archive.bytes(&layers())).unwrap();
            let count = |archive: &Archive<'_>| {
                let image = opened.image(&archive.selection());
                image.map(|image| image.layer_digests().count())
            };
            assert_eq!(count(&archive).unwrap(), 1);
            // The complete form of the name `a`.
            let other = Archive {
                wanted: Some(Name(1)),
                ..archive
            };
            assert_eq!(count(&other).unwrap(), 3);
            let any = Archive {
                wanted: None,
                ..other
            };
            count(&any).unwrap_err();
        }
    }

    #[test]
    fn a_list_can_be_long() {
        for format in [Format::Docker, Format::Layout] {
            let archive = Archive {
                copies: Some(1000),
                ..archive(format)
            };
            let bytes = archive.bytes(&layers());
            let list = String::from_utf8_lossy(&bytes);
            assert_eq!(list.matches("example.com/b:1").count(), 1001);
        }
    }

    #[test]
    fn nested_indexes_are_followed_up_to_the_limit() {
        for (index_depth, is_accepted) in [(3, true), (4, false)] {
            let mut archive = archive(Format::Layout);
            archive.first = ArchivedImage {
                index_depth,
                platform: Some(ListedPlatform::Guest),
                ..image(2)
            };
            // The other image has the same name, so it must be for another platform.
            archive.others[0].platform = Some(ListedPlatform::Other);
            let opened = open(&archive.bytes(&layers())).unwrap();
            assert_eq!(opened.image(&archive.selection()).is_ok(), is_accepted);
        }
    }
}
