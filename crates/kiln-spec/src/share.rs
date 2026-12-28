//! Host directories that a VM shares with its guest.

use std::collections::BTreeSet;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Step;
use crate::validation::check_name;
use crate::{HostUse, SpecError, VmSpec};

/// The maximum length of a tag, which virtio-fs sets.
const MAX_TAG_LENGTH: usize = 36;

/// A host directory that the guest can mount over virtio-fs.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShareSpec {
    /// The name by which the guest mounts the directory, as in `mount -t virtiofs share0 /mnt`: at
    /// most 36 letters, digits, `-`, `_` and `.`. The default is `share0` for the first share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// The directory on the host. Forks and restored VMs share the same directory, not a copy.
    #[schemars(extend("x-kiln-host-resource" = [HostUse::READ_DIRECTORY, HostUse::WRITE_DIRECTORY]))]
    pub path: PathBuf,
    /// Whether the guest can only read the files.
    #[serde(default)]
    pub read_only: bool,
    /// Whether the guest can use extended attributes, for example for file capabilities or an
    /// overlay file system. The guest then sends more requests, which makes writes to many small
    /// files slower.
    #[serde(default)]
    pub extended_attributes: bool,
}

/// The host side of a shared directory.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShareOverrides {
    /// The directory on the host. The guest expects the files that it has open to exist here under
    /// the same names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

impl ShareOverrides {
    /// Applies the overrides to a share.
    pub(crate) fn apply_to(&self, share: &mut ShareSpec) {
        if let Some(path) = &self.path {
            share.path.clone_from(path);
        }
    }
}

impl VmSpec {
    /// Checks that each share has a valid and unique tag.
    pub(crate) fn check_shares(&self) -> Result<(), SpecError> {
        let mut known = BTreeSet::new();
        for (position, share) in self.shares.iter().enumerate() {
            let Some(tag) = &share.tag else { continue };
            let checked = check_name(tag).and_then(|()| {
                if tag.len() > MAX_TAG_LENGTH {
                    let problem = format!("a tag has at most {MAX_TAG_LENGTH} characters");
                    return Err(SpecError::invalid(problem));
                }
                if !known.insert(tag) {
                    let problem = format!("another share has the tag `{tag}`");
                    return Err(SpecError::invalid(problem));
                }
                Ok(())
            });
            checked.map_err(|error| {
                let entry = error.within_field("tag").within(Step::Entry(position));
                entry.within_field("shares")
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;
    use serde_json::json;

    use super::*;

    /// Returns the validated spec of a VM with shares of these tags.
    fn with_tags(tags: &[Option<&str>]) -> Result<VmSpec, SpecError> {
        let shares: Vec<_> = tags
            .iter()
            .map(|tag| json!({ "path": "/srv", "tag": tag }))
            .collect();
        let mut spec = VmSpec::from_value(json!({
            "boot": { "kernel": "/vmlinux" },
            "shares": shares,
        }))?;
        spec.name_devices();
        spec.validate()?;
        Ok(spec)
    }

    #[test]
    fn the_default_tag_contains_the_position() {
        let spec = with_tags(&[None, Some("data"), None]).unwrap();
        let tags: Vec<_> = spec
            .shares
            .iter()
            .filter_map(|share| share.tag.as_deref())
            .collect();
        assert_eq!(tags, ["share0", "data", "share2"]);
    }

    #[test]
    fn an_invalid_tag_is_refused() {
        let long = "a".repeat(37);
        for tags in [
            &[Some(""), None][..],
            &[Some("a/b")],
            &[Some(&long)],
            &[Some("a"), Some("a")],
            &[None, Some("share0")],
        ] {
            let error = with_tags(tags).unwrap_err();
            assert_eq!(error.code(), ErrorCode::InvalidValue, "{tags:?}");
        }
        with_tags(&[Some(&long[1..])]).unwrap();
    }
}
