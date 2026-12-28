//! Merging of the disk layers of a background VM.
//!
//! The confined process of the VM can neither open nor create files. This command therefore merges
//! the layers, which never change, while the guest runs. The process only receives the result.

use std::fs;
use std::path::Path;

use kiln_error_codes::ErrorCode;
use kiln_sdk::Error as ClientError;
use kiln_spec::{DiskSpec, PassedPath, VmSpec};
use kiln_vmm::merge_layers;

use super::BackgroundVm;
use crate::failure::Failure;

impl BackgroundVm {
    /// Merges all layers of a disk into the new file `merged`, and makes the VM use this file. The
    /// disk is the one with this ID, or the only one with several layers. Stops the merge once
    /// `is_wanted` returns false. No new file remains after a failure, unless the VM may use it.
    pub(crate) fn merge_disk_layers(
        &self,
        id: Option<&str>,
        merged: &Path,
        is_wanted: impl Fn() -> bool,
    ) -> Result<(), Failure> {
        let spec = self.recorded()?.spec;
        let disk = disk_to_merge(&spec, id)?;
        check_paths(disk)?;
        let count = disk.layers.len();
        merge_layers(&disk.layers, merged, is_wanted).map_err(|error| Failure {
            code: error.code(),
            detail: error.to_string(),
            fix: None,
        })?;
        if !self.has_stopped() {
            let id = disk.id.as_deref().unwrap_or_default();
            let replaced = self.client.use_merged_layer(id, count, merged);
            if let Err(ClientError::Problem(_)) = &replaced
                && let Err(error) = fs::remove_file(merged)
            {
                log::warn!("cannot remove {}: {error}", merged.display());
            }
            replaced.map_err(|error| self.client.failure(error))?;
        }
        // A fork may have added a layer during the merge.
        let mut recorded = self.recorded()?;
        let mut disks = recorded.spec.disks.iter_mut();
        if let Some(now) = disks.find(|now| now.id == disk.id)
            && now.layers.starts_with(&disk.layers)
        {
            now.layers.splice(..count, [merged.to_owned()]);
            self.directory.write_vm(&recorded)?;
        }
        Ok(())
    }
}

/// Checks that this process can open the layers of a disk. A file descriptor in the spec was only
/// valid for the request that created the VM.
fn check_paths(disk: &DiskSpec) -> Result<(), Failure> {
    let mut layers = disk.layers.iter();
    let Some(passed) = layers.find(|path| PassedPath::parse(path).is_some()) else {
        return Ok(());
    };
    let id = disk.id.as_deref().unwrap_or_default();
    Err(Failure {
        code: ErrorCode::InvalidValue,
        detail: format!(
            "the layer `{}` of the disk `{id}` was passed as a file descriptor, so this command \
             cannot open it",
            passed.display()
        ),
        fix: Some("create the VM with the paths of its layers".to_owned()),
    })
}

/// Returns the disk with this ID, or the only disk with several layers.
fn disk_to_merge<'spec>(spec: &'spec VmSpec, id: Option<&str>) -> Result<&'spec DiskSpec, Failure> {
    let failure = |detail: String| Failure {
        code: ErrorCode::InvalidValue,
        detail,
        fix: None,
    };
    let has_several_layers = |disk: &&DiskSpec| disk.layers.len() > 1;
    if let Some(id) = id {
        let mut disks = spec.disks.iter();
        let disk = disks.find(|disk| disk.id.as_deref() == Some(id));
        let disk = disk.ok_or_else(|| Failure {
            code: ErrorCode::DeviceNotFound,
            ..failure(format!("the VM has no disk `{id}`"))
        })?;
        return Some(disk).filter(has_several_layers).ok_or_else(|| {
            let count = disk.layers.len();
            failure(format!(
                "the disk `{id}` has {count} layers in the spec of the VM, and a merge requires at \
                 least 2"
            ))
        });
    }
    let mut candidates = spec.disks.iter().filter(has_several_layers);
    match (candidates.next(), candidates.next()) {
        (Some(disk), None) => Ok(disk),
        (None, _) => Err(failure("the VM has no disk with several layers".to_owned())),
        (Some(_), Some(_)) => Err(Failure {
            fix: Some("select one with `--disk ID`".to_owned()),
            ..failure("the VM has more than one disk with several layers".to_owned())
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a spec with disks with these numbers of layers.
    fn spec(layer_counts: &[usize]) -> VmSpec {
        let disks = layer_counts.iter().map(|count| DiskSpec {
            layers: vec!["/layer".into(); *count],
            ..DiskSpec::new("/image")
        });
        let mut spec = VmSpec {
            disks: disks.collect(),
            ..VmSpec::default()
        };
        spec.name_devices();
        spec
    }

    #[test]
    fn passed_layers_cannot_be_merged() {
        let mut disk = spec(&[2]).disks.remove(0);
        check_paths(&disk).unwrap();
        disk.layers[1] = "/dev/fd/5/disk-disk0".into();
        let failure = check_paths(&disk).unwrap_err();
        assert_eq!(failure.code, ErrorCode::InvalidValue);
        assert!(failure.detail.contains("disk0"), "{}", failure.detail);
    }

    #[test]
    fn the_only_disk_with_several_layers_needs_no_id() {
        let chosen = |counts: &[usize], id| {
            let spec = spec(counts);
            let disk = disk_to_merge(&spec, id).map(|disk| disk.id.clone().unwrap());
            disk.map_err(|failure| failure.code)
        };
        assert_eq!(chosen(&[0, 2, 1], None).unwrap(), "disk1");
        assert_eq!(chosen(&[3, 2], Some("disk1")).unwrap(), "disk1");
        for counts in [&[1, 1][..], &[2, 2]] {
            assert_eq!(chosen(counts, None).unwrap_err(), ErrorCode::InvalidValue);
        }
        let one_layer = chosen(&[1, 2], Some("disk0")).unwrap_err();
        assert_eq!(one_layer, ErrorCode::InvalidValue);
        let absent = chosen(&[2], Some("data")).unwrap_err();
        assert_eq!(absent, ErrorCode::DeviceNotFound);
    }
}
