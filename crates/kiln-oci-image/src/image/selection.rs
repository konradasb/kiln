//! The selection of an image from an index, which can contain several images, and several platforms
//! of each.

use std::collections::BTreeSet;

use super::OPERATING_SYSTEM;
use crate::architecture::Architecture;
use crate::blob_source::{BlobSource, read_document};
use crate::documents::{Descriptor, Index, MediaType, Platform};
use crate::error::ImageError;
use crate::reference::ImageReference;

/// The image that a user wants from a set of images.
#[derive(Clone, Debug)]
pub struct Selection {
    /// The name, such as `docker.io/library/alpine:latest`, or the digest. Without it, there must
    /// be only one image.
    pub name: Option<String>,
    /// The processor architecture.
    pub architecture: Architecture,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            name: None,
            architecture: Architecture::HOST,
        }
    }
}

/// Returns whether two texts are the same name of an image, possibly in a short and a complete
/// form.
pub(crate) fn is_same_name(one: &str, other: &str) -> bool {
    let parse = |text: &str| text.parse::<ImageReference>().ok();
    one == other || parse(one).is_some_and(|one| Some(one) == parse(other))
}

/// Returns the manifests with the selected name, or all if there is only one image.
pub(super) fn select_name(
    mut manifests: Vec<Descriptor>,
    selection: &Selection,
) -> Result<Vec<Descriptor>, ImageError> {
    if let Some(name) = &selection.name {
        let available = labels(manifests.iter());
        manifests.retain(|manifest| {
            let mut names = manifest.names();
            names.any(|other| is_same_name(other, name)) || manifest.digest.to_string() == *name
        });
        if manifests.is_empty() {
            return Err(ImageError::NoSuchImage {
                name: name.clone(),
                available,
            });
        }
        return Ok(manifests);
    }
    // The manifests can be the platforms of one image, or an image with several names.
    let names: BTreeSet<_> = manifests
        .iter()
        .filter_map(|it| it.names().next())
        .collect();
    let digests: BTreeSet<_> = manifests.iter().map(|manifest| manifest.digest).collect();
    if names.len() > 1 && digests.len() > 1 {
        return Err(ImageError::SeveralImages(labels(manifests.iter())));
    }
    if manifests.is_empty() {
        return Err(ImageError::NoImage);
    }
    Ok(manifests)
}

/// Returns the best of these manifests for an architecture.
///
/// # Errors
///
/// Fails if there is no manifest for the architecture, or if there are several images for it.
pub(super) fn select_image(
    manifests: &[Descriptor],
    source: &impl BlobSource,
    architecture: Architecture,
) -> Result<Descriptor, ImageError> {
    let select = |manifests: &[Descriptor]| {
        let best = select_platform(manifests.to_vec(), architecture)?;
        check_only_image(manifests, &best, architecture).map(|()| best)
    };
    match select(manifests) {
        Err(ImageError::SeveralImages(_)) => select(&without_parts(manifests, source)),
        result => result,
    }
}

/// Returns the manifests that no listed index contains. `oras cp` lists the index of an image, and
/// also the manifest of each platform.
fn without_parts(manifests: &[Descriptor], source: &impl BlobSource) -> Vec<Descriptor> {
    let indexes = manifests.iter().filter(|it| it.kind() == MediaType::Index);
    // The same index can be listed many times, and is read once.
    let indexes: BTreeSet<_> = indexes.map(|index| index.digest).collect();
    let parts: BTreeSet<_> = indexes
        .iter()
        // A layout can lack the content of an index that is not selected.
        .filter_map(|index| read_document(source, index, "index").ok())
        .filter_map(|content| serde_json::from_slice::<Index>(&content).ok())
        .flat_map(|index| index.manifests)
        .map(|manifest| manifest.digest)
        .collect();
    let is_whole = |manifest: &&Descriptor| !parts.contains(&manifest.digest);
    manifests.iter().filter(is_whole).cloned().collect()
}

/// Fails if another manifest fits the architecture as well as the best one. The manifests are then
/// not the platforms of one image. For example, `skopeo copy` keeps a replaced image in a layout,
/// and removes only its name.
fn check_only_image(
    manifests: &[Descriptor],
    best: &Descriptor,
    architecture: Architecture,
) -> Result<(), ImageError> {
    let variant = |manifest: &Descriptor| manifest.platform.as_ref()?.variant.clone();
    let best_rank = rank(best, architecture);
    let is_equal = |other: &&Descriptor| {
        let rank = rank(other, architecture);
        // Without a platform, a manifest can be for any.
        let can_be_same = other.platform.is_none()
            || best.platform.is_none()
            || (rank == best_rank && (rank == Some(0) || variant(other) == variant(best)));
        rank.is_some() && can_be_same
    };
    let equal: Vec<_> = manifests.iter().filter(is_equal).collect();
    let digests: BTreeSet<_> = equal.iter().map(|manifest| manifest.digest).collect();
    if digests.len() <= 1 {
        return Ok(());
    }
    let labels = labels(equal.into_iter());
    if labels.len() == digests.len() {
        return Err(ImageError::SeveralImages(labels));
    }
    // Some of the images have the same name.
    let digests = digests.iter().map(ToString::to_string).collect();
    Err(ImageError::SeveralImages(digests))
}

/// Returns the complete names of a manifest. If it has none, they are those of the other platforms.
pub(super) fn references(manifests: &[Descriptor], selected: &Descriptor) -> Vec<ImageReference> {
    let own = manifests
        .iter()
        .filter(|manifest| manifest.digest == selected.digest);
    let mut names: Vec<_> = own.filter_map(Descriptor::reference).collect();
    if names.is_empty() {
        names.extend(manifests.iter().filter_map(Descriptor::reference));
    }
    names.sort();
    names.dedup();
    names
}

/// Returns a text for each image with which the user can select it: its name, or its digest if it
/// has none.
fn labels<'a>(manifests: impl Iterator<Item = &'a Descriptor>) -> Vec<String> {
    let label = |manifest: &Descriptor| {
        let name = manifest.names().next();
        let name = name.map(|name| name.escape_debug().to_string());
        name.unwrap_or_else(|| manifest.digest.to_string())
    };
    let labels: BTreeSet<_> = manifests.map(label).collect();
    labels.into_iter().collect()
}

/// Returns the manifest for an architecture.
pub(crate) fn select_platform(
    manifests: Vec<Descriptor>,
    architecture: Architecture,
) -> Result<Descriptor, ImageError> {
    let platforms = manifests.iter().filter(|manifest| !manifest.is_no_image());
    let available = platforms.filter_map(|manifest| manifest.platform.as_ref().map(display));
    let available = available.collect();
    // The best manifest is the first one with the lowest rank.
    let ranked = manifests.into_iter().filter_map(|manifest| {
        let rank = rank(&manifest, architecture)?;
        Some((rank, manifest))
    });
    ranked
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, manifest)| manifest)
        .ok_or(ImageError::Platform {
            architecture,
            available,
        })
}

/// Returns how well a manifest fits, from 0 for the best, or nothing if it does not.
fn rank(manifest: &Descriptor, architecture: Architecture) -> Option<u8> {
    if manifest.is_no_image() {
        return None;
    }
    let Some(platform) = &manifest.platform else {
        // The configuration contains the platform too, and is checked later.
        return Some(2);
    };
    if platform.architecture != architecture.name() || platform.os != OPERATING_SYSTEM {
        return None;
    }
    // A variant can require features that the host lacks, such as AVX-512 for `v4`.
    let basic = match architecture {
        Architecture::Amd64 => "v1",
        Architecture::Arm64 => "v8",
    };
    match platform.variant.as_deref() {
        None | Some("") => Some(0),
        Some(variant) if variant == basic => Some(0),
        Some(_) => Some(1),
    }
}

/// Returns a platform as text, such as `linux/arm64/v8`.
pub(super) fn display(platform: &Platform) -> String {
    let mut text = format!("{}/{}", platform.os, platform.architecture);
    if let Some(variant) = &platform.variant {
        text.push('/');
        text.push_str(variant);
    }
    text.escape_debug().to_string()
}
