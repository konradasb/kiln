//! Merging of the disk layers of a background VM.
//!
//! The confined process of the VM can neither open nor create files. This command therefore merges
//! the layers, which never change, while the guest runs. The process only receives the result.
//!
//! Only the process can read layers without a path, such as former temporary overlays. It first
//! merges them into a file that this command creates.

mod interrupted;

use std::fs;
use std::path::{Path, PathBuf};

use kiln_error_codes::ErrorCode;
use kiln_spec::{DiskSpec, PassedPath, VmSpec};
use kiln_vmm::merge_layers;

use super::BackgroundVm;
use super::kill_points::{KillPoint, reach};
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::runtime_directory::UnfinishedMerge;
use crate::vm_client::leaves_files_unused;

/// The suffix of the file for the layers without a path, until they are merged with the others.
const UNLISTED: &str = ".unlisted";

impl BackgroundVm {
    /// Merges all layers of a disk into the new file `merged`, and makes the VM use this file. The
    /// disk is the one with this ID, or the only one that can have several layers. A signal ends
    /// the merge. No new file remains after a failure, unless the VM may use it.
    pub(crate) fn merge_disk_layers(
        &self,
        id: Option<&str>,
        merged: &Path,
        signals: &DeferredSignals,
    ) -> Result<(), Failure> {
        // An interrupted merge can have replaced the layers already.
        drop(self.begin_change()?);
        let spec = self.recorded()?.spec;
        let is_running = !self.has_stopped();
        let disk = disk_to_merge(&spec, id, is_running)?;
        check_paths(disk)?;
        let count = if is_running && disk.temporary_overlay.is_some() {
            self.merge_with_unlisted(disk, merged, signals)?
        } else {
            merge(&disk.layers, merged, signals)?;
            disk.layers.len()
        };
        self.replace_merged_layers(disk, count, merged)
    }

    /// Makes the VM use the file `merged` in place of the lowest `count` layers of a disk. Removes
    /// the file after a failure, unless the VM may use it.
    pub(super) fn replace_merged_layers(
        &self,
        disk: &DiskSpec,
        count: usize,
        merged: &Path,
    ) -> Result<(), Failure> {
        // A fork replaces the layers too, in the process and in the record.
        let _change = self.begin_change().inspect_err(|_| remove_unused(merged))?;
        // The process keeps the merged layer, so the record must be able to contain it.
        let is_writable = self
            .recorded()
            .and_then(|recorded| self.directory.check_writable(&recorded));
        is_writable.inspect_err(|_| remove_unused(merged))?;
        let merge = UnfinishedMerge {
            disk: disk.id.clone().unwrap_or_default(),
            layers: disk.layers.clone(),
            merged: merged.to_owned(),
        };
        // A VM that has stopped in the meantime has lost its temporary overlays, and must not start
        // with their content. The request then fails.
        let is_in_use = count > disk.layers.len() || !self.has_stopped();
        if is_in_use {
            self.request_replacement(&merge, count)?;
        }
        let mut recorded = self.recorded()?;
        let is_replaced = replace_layers(&mut recorded.spec, &merge);
        if is_replaced {
            self.directory.write_vm(&recorded)?;
        }
        if is_in_use {
            return self.directory.remove_unfinished_merge();
        }
        if is_replaced {
            return Ok(());
        }
        // Another command has removed the disk, or has merged its layers. The process of a running
        // VM refuses the file in this case.
        remove_unused(merged);
        Err(Failure {
            code: ErrorCode::DeviceNotFound,
            ..invalid(format!(
                "the VM no longer has the disk `{}` with the layers that were merged",
                merge.disk
            ))
        })
    }

    /// Makes the process use the merged layer in place of the lowest `count` ones. After a failure
    /// with an unknown result, the next command completes the merge.
    fn request_replacement(&self, merge: &UnfinishedMerge, count: usize) -> Result<(), Failure> {
        let written = self.directory.write_unfinished_merge(merge);
        written.inspect_err(|_| remove_unused(&merge.merged))?;
        reach(KillPoint::MergeAnnounced);
        let replaced = self
            .client
            .use_merged_layer(&merge.disk, count, &merge.merged);
        reach(KillPoint::LayersReplaced);
        let Err(error) = replaced else {
            return Ok(());
        };
        if leaves_files_unused(&error) {
            remove_unused(&merge.merged);
            if let Err(failure) = self.directory.remove_unfinished_merge() {
                log::warn!("{}", failure.detail);
            }
        }
        Err(self.client.failure(error))
    }

    /// Merges the layers in the spec of a disk and those that only the VM can read. Returns the
    /// number of merged layers.
    fn merge_with_unlisted(
        &self,
        disk: &DiskSpec,
        merged: &Path,
        signals: &DeferredSignals,
    ) -> Result<usize, Failure> {
        let client = self.client.cancelled_by(signals.file()?);
        let id = disk.id.as_deref().unwrap_or_default();
        let listed = disk.layers.len();
        if listed == 0 {
            let unlisted = client.merge_unlisted_layers(id, merged)?.unlisted;
            return if unlisted == 0 {
                Err(invalid(format!("the disk `{id}` has no layers")))
            } else {
                Ok(unlisted)
            };
        }
        let mut upper = merged.as_os_str().to_owned();
        upper.push(UNLISTED);
        let upper = PathBuf::from(upper);
        let unlisted = client.merge_unlisted_layers(id, &upper)?.unlisted;
        if unlisted == 0 {
            check_layer_count(disk)?;
            merge(&disk.layers, merged, signals)?;
            return Ok(listed);
        }
        let mut layers = disk.layers.clone();
        layers.push(upper.clone());
        let result = merge(&layers, merged, signals);
        remove_unused(&upper);
        result.map(|()| listed.saturating_add(unlisted))
    }
}

/// Replaces the merged layers of a disk in a recorded spec. Returns false without a change if the
/// disk no longer has them, or has the merged one already. Further layers, which a fork may have
/// added during the merge, remain.
fn replace_layers(recorded: &mut VmSpec, merge: &UnfinishedMerge) -> bool {
    if uses(recorded, merge) {
        return false;
    }
    let mut disks = recorded.disks.iter_mut();
    let is_merged = |disk: &&mut DiskSpec| {
        disk.id.as_deref() == Some(&merge.disk) && disk.layers.starts_with(&merge.layers)
    };
    let Some(disk) = disks.find(is_merged) else {
        return false;
    };
    let count = merge.layers.len();
    disk.layers.splice(..count, [merge.merged.clone()]);
    true
}

/// Returns whether the lowest layer of the disk is the merged one.
fn uses(spec: &VmSpec, merge: &UnfinishedMerge) -> bool {
    let mut disks = spec.disks.iter();
    let disk = disks.find(|disk| disk.id.as_deref() == Some(&merge.disk));
    disk.is_some_and(|disk| disk.layers.first() == Some(&merge.merged))
}

/// Removes a new file that no VM uses.
fn remove_unused(file: &Path) {
    if let Err(error) = fs::remove_file(file) {
        log::warn!("cannot remove {}: {error}", file.display());
    }
}

/// Checks that this process can open the layers of a disk. A file descriptor in the spec was only
/// valid for the request that created the VM, and a disk server provides no complete file.
fn check_paths(disk: &DiskSpec) -> Result<(), Failure> {
    let id = disk.id.as_deref().unwrap_or_default();
    let mut layers = disk.layers.iter();
    if let Some(served) = layers.find(|path| disk.served_layer(path).is_some()) {
        return Err(Failure {
            fix: Some(
                "merge the files of the layers where the disk server has them, with `kiln disk \
                 merge --output FILE LAYER...`"
                    .to_owned(),
            ),
            ..invalid(format!(
                "the layer `{}` of the disk `{id}` comes from a disk server, so this command \
                 cannot open it",
                served.display()
            ))
        });
    }
    let mut layers = disk.layers.iter();
    let Some(passed) = layers.find(|path| PassedPath::parse(path).is_some()) else {
        return Ok(());
    };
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

/// Merges layers into a new file, until a signal arrives.
fn merge(layers: &[PathBuf], merged: &Path, signals: &DeferredSignals) -> Result<(), Failure> {
    merge_layers(layers, merged, || signals.are_absent()).map_err(|error| Failure {
        code: error.code(),
        detail: error.to_string(),
        fix: None,
    })
}

/// Returns the failure for a disk whose layers cannot be merged.
fn invalid(detail: String) -> Failure {
    Failure {
        code: ErrorCode::InvalidValue,
        detail,
        fix: None,
    }
}

/// Checks that the spec of a disk contains several layers.
fn check_layer_count(disk: &DiskSpec) -> Result<(), Failure> {
    let count = disk.layers.len();
    if count > 1 {
        return Ok(());
    }
    let id = disk.id.as_deref().unwrap_or_default();
    Err(invalid(format!(
        "the disk `{id}` has {count} layers in the spec of the VM, and a merge requires at least 2"
    )))
}

/// Returns the disk with this ID, or the only disk that can have several layers. Only the process
/// of a running VM knows the number of layers below a temporary overlay.
fn disk_to_merge<'spec>(
    spec: &'spec VmSpec,
    id: Option<&str>,
    is_running: bool,
) -> Result<&'spec DiskSpec, Failure> {
    let can_have_several_layers = |disk: &&DiskSpec| {
        disk.layers.len() > 1 || (is_running && disk.temporary_overlay.is_some())
    };
    if let Some(id) = id {
        let mut disks = spec.disks.iter();
        let disk = disks.find(|disk| disk.id.as_deref() == Some(id));
        let disk = disk.ok_or_else(|| Failure {
            code: ErrorCode::DeviceNotFound,
            ..invalid(format!("the VM has no disk `{id}`"))
        })?;
        if !can_have_several_layers(&disk) {
            check_layer_count(disk)?;
        }
        return Ok(disk);
    }
    let mut candidates = spec.disks.iter().filter(can_have_several_layers);
    match (candidates.next(), candidates.next()) {
        (Some(disk), None) => Ok(disk),
        (None, _) => Err(invalid("the VM has no disk with several layers".to_owned())),
        (Some(_), Some(_)) => Err(Failure {
            fix: Some("select one with `--disk ID`".to_owned()),
            ..invalid(
                "the VM has more than one disk with several layers or a temporary overlay"
                    .to_owned(),
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use kiln_spec::LayerServerSpec;
    use kiln_test_files::TestDirectory;

    use super::*;
    use crate::background::tests::running_vm;
    use crate::runtime_directory::RuntimeDirectory;

    #[test]
    fn a_vm_whose_record_cannot_change_keeps_its_layers() {
        let files = TestDirectory::new("merged-layers");
        let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
        let claim = directory.clone().claim().unwrap();
        let recorded = running_vm(spec(&[2]));
        directory.write_vm(&recorded).unwrap();
        // A directory in place of the new record simulates a full file system.
        fs::create_dir(files.join("runtime/web/vm.json.new")).unwrap();
        let merged = files.join("merged");
        fs::write(&merged, "merged").unwrap();
        let vm = BackgroundVm::new(directory);
        let replaced = vm.replace_merged_layers(&recorded.spec.disks[0], 2, &merged);
        let code = replaced.unwrap_err().code;
        assert_eq!(code, ErrorCode::RuntimeDirectoryNotUsable);
        assert!(!merged.exists());
        drop(claim);
    }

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
    fn only_the_merged_layers_are_replaced() {
        let mut spec = spec(&[0, 2]);
        let merge = |merged: &str| UnfinishedMerge {
            disk: "disk1".to_owned(),
            layers: vec!["/layer".into(); 2],
            merged: merged.into(),
        };
        spec.disks[1].layers.push("/new".into());
        let merged = Path::new("/merged");
        assert!(replace_layers(&mut spec, &merge("/merged")));
        assert_eq!(spec.disks[1].layers, [merged, Path::new("/new")]);
        // Another merge of the same layers ends later.
        assert!(!replace_layers(&mut spec, &merge("/late")));
        assert_eq!(spec.disks[1].layers, [merged, Path::new("/new")]);
        spec.disks.pop();
        assert!(!replace_layers(&mut spec, &merge("/late")));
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
    fn served_layers_cannot_be_merged() {
        let mut disk = spec(&[2]).disks.remove(0);
        disk.set_layer_server(LayerServerSpec::new("/run/s"));
        check_paths(&disk).unwrap();
        disk.layers[0] = "/run/s/first".into();
        let failure = check_paths(&disk).unwrap_err();
        assert_eq!(failure.code, ErrorCode::InvalidValue);
        assert!(
            failure.detail.contains("/run/s/first"),
            "{}",
            failure.detail
        );
    }

    #[test]
    fn the_only_disk_with_several_layers_needs_no_id() {
        let chosen = |counts: &[usize], id| {
            let spec = spec(counts);
            let disk = disk_to_merge(&spec, id, true).map(|disk| disk.id.clone().unwrap());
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

    #[test]
    fn a_temporary_overlay_can_have_other_layers_in_a_running_vm() {
        let mut spec = spec(&[1, 0]);
        spec.disks[1].temporary_overlay = Some("/var/tmp".into());
        for id in [None, Some("disk1")] {
            let disk = disk_to_merge(&spec, id, true).unwrap();
            assert_eq!(disk.id.as_deref(), Some("disk1"));
            let failure = disk_to_merge(&spec, id, false).unwrap_err();
            assert_eq!(failure.code, ErrorCode::InvalidValue);
        }
        spec.disks[0].layers.push("/other".into());
        let failure = disk_to_merge(&spec, None, true).unwrap_err();
        assert_eq!(failure.fix.as_deref(), Some("select one with `--disk ID`"));
    }
}
