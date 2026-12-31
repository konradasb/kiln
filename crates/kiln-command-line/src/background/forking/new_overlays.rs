//! The new overlays for a VM and its children at a fork.

use std::collections::BTreeMap;
use std::fs;
use std::os::fd::OwnedFd;
use std::path::Path;

use kiln_api::NewOverlay as SentOverlay;
use kiln_error_codes::ErrorCode;
use kiln_sdk::OverlayLocation;
use kiln_sdk::fork_files::{OverlayNames, create_overlay_for};
use kiln_spec::{DiskSpec, VmSpec, descriptor_in};

use crate::failure::Failure;

/// Returns the error for an overlay that was passed as a file descriptor.
fn no_place(disk: &DiskSpec) -> Failure {
    let id = disk.id.as_deref().unwrap_or_default();
    Failure {
        code: ErrorCode::OverlayNotUsable,
        detail: format!(
            "the overlay of `{id}` was passed as a file descriptor, so Kiln does not know where to \
             create a new one"
        ),
        fix: Some("create the VM with the path of the overlay".to_owned()),
    }
}

/// What a VM does after its fork.
#[derive(Debug)]
pub(super) enum ParentNow {
    /// It uses the overlays in this spec, which its process has reported.
    Uses(Box<VmSpec>),
    /// Its process has ended, and can no longer write to an overlay.
    Ended,
    /// Its process does not respond, and could still complete the fork.
    Unknown,
}

/// The new overlays of one VM. Their files are removed on drop, unless they are kept.
#[derive(Debug, Default)]
pub(super) struct NewOverlays {
    /// The locations, by the ID of the disk.
    locations: BTreeMap<String, OverlayLocation>,
}

impl NewOverlays {
    /// Creates an overlay for each disk that has one, and returns the resources to send. Each new
    /// overlay has the same lifetime as the current one, unless `temporary` names a directory for
    /// temporary overlays.
    pub(super) fn create(
        &mut self,
        spec: &VmSpec,
        temporary: Option<&Path>,
        names: &mut OverlayNames,
    ) -> Result<BTreeMap<String, SentOverlay<OwnedFd>>, Failure> {
        let mut sent = BTreeMap::new();
        for disk in spec.disks.iter().filter(|disk| disk.has_overlay()) {
            let current = disk.temporary_overlay.as_ref().or(disk.overlay.as_ref());
            // The number of a descriptor was only valid for the request that created the VM.
            if temporary.is_none() && current.and_then(descriptor_in).is_some() {
                return Err(no_place(disk));
            }
            let directory = temporary.or(disk.temporary_overlay.as_deref());
            let (location, new) = match (directory, &disk.overlay) {
                (None, Some(path)) => {
                    let new = names.create_beside_for(disk, path)?;
                    let path = new.overlay.clone().unwrap_or_default();
                    (OverlayLocation::File(path), new)
                }
                (directory, _) => {
                    let directory = directory.unwrap_or(Path::new("/"));
                    let location = OverlayLocation::Temporary(directory.to_owned());
                    let new = create_overlay_for(disk, &location)?;
                    (location, new)
                }
            };
            let id = disk.id.clone().unwrap_or_default();
            // The file is removed on drop from now on.
            self.locations.insert(id.clone(), location);
            sent.insert(id, new);
        }
        Ok(sent)
    }

    /// Records in the spec of a VM which of these overlays it uses now, and removes the others.
    /// From the spec that the VM process reports, this method uses only the choice between the new
    /// and the old overlay. Returns whether the spec has changed.
    ///
    /// While the state of the VM is unknown, an empty overlay remains, but is not recorded.
    pub(super) fn settle(mut self, recorded: &mut VmSpec, now: &ParentNow) -> bool {
        let mut has_changed = false;
        for disk in &mut recorded.disks {
            let id = disk.id.clone().unwrap_or_default();
            // A temporary overlay has no name, like the previous one.
            let Some(OverlayLocation::File(new)) = self.locations.get(&id) else {
                continue;
            };
            let reported = match now {
                ParentNow::Uses(spec) => spec.disks.iter().find(|now| now.id == disk.id),
                ParentNow::Ended | ParentNow::Unknown => None,
            };
            let is_used = match (reported, now) {
                // Another client can have forked the VM since, which makes the overlay a layer.
                (Some(now), _) => now
                    .overlay
                    .iter()
                    .chain(&now.layers)
                    .any(|used| used == new),
                // An overlay with data must not be lost.
                (None, _) if fs::metadata(new).is_ok_and(|file| file.len() > 0) => true,
                (None, ParentNow::Ended) => false,
                (None, ParentNow::Uses(_) | ParentNow::Unknown) => {
                    log::warn!(
                        "the VM did not say whether it uses {}, so Kiln keeps the file",
                        new.display()
                    );
                    self.locations.remove(&id);
                    continue;
                }
            };
            if is_used {
                disk.layers.extend(disk.overlay.replace(new.clone()));
                self.locations.remove(&id);
                has_changed = true;
            }
        }
        has_changed
    }

    /// Records these overlays in the spec of a child. The current overlays of the parent are empty,
    /// and their previous content is in a layer already.
    pub(super) fn describe(&self, child: &mut VmSpec) {
        for disk in &mut child.disks {
            let location = self.locations.get(disk.id.as_deref().unwrap_or_default());
            (disk.overlay, disk.temporary_overlay) = match location.cloned() {
                Some(OverlayLocation::File(path)) => (Some(path), None),
                Some(OverlayLocation::Temporary(directory)) => (None, Some(directory)),
                None => (None, None),
            };
        }
    }

    /// Keeps the files.
    pub(super) fn keep(mut self) {
        self.locations.clear();
    }
}

impl Drop for NewOverlays {
    fn drop(&mut self) {
        for location in self.locations.values() {
            if let OverlayLocation::File(path) = location
                && let Err(error) = fs::remove_file(path)
            {
                log::warn!("cannot remove {}: {error}", path.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::{env, process};

    use kiln_spec::DiskSpec;
    use serde_json::json;

    use super::*;

    /// Returns a spec with a disk that has this overlay, and a disk without one.
    fn spec(overlay: &Path) -> VmSpec {
        let disk = |document| serde_json::from_value::<DiskSpec>(document).unwrap();
        let mut spec = VmSpec {
            disks: vec![
                disk(json!({ "path": "/disk", "overlay": overlay, "layers": ["/first"] })),
                disk(json!({ "path": "/other", "read_only": true })),
            ],
            ..VmSpec::default()
        };
        spec.name_devices();
        spec
    }

    #[test]
    fn a_passed_overlay_has_no_directory_for_new_ones() {
        let names = &mut OverlayNames::default();
        let persistent = spec(Path::new("/dev/fd/5"));
        let mut temporary = persistent.clone();
        temporary.disks[0].temporary_overlay = temporary.disks[0].overlay.take();
        for spec in [persistent, temporary] {
            let error = NewOverlays::default().create(&spec, None, names);
            assert_eq!(error.unwrap_err().code, ErrorCode::OverlayNotUsable);
        }
    }

    #[test]
    fn a_vm_that_does_not_respond_keeps_its_new_overlay() {
        let name = format!("kiln-unsettled-overlays-{}", process::id());
        let directory = env::temp_dir().join(name);
        fs::create_dir(&directory).unwrap();
        let mut parent = spec(&directory.join("web.overlay"));
        let before = parent.clone();
        let new = directory.join("web.overlay.1");
        let settle = |parent: &mut VmSpec, content: &str, now: ParentNow| {
            let mut own = NewOverlays::default();
            own.create(parent, None, &mut OverlayNames::default())
                .unwrap();
            fs::write(&new, content).unwrap();
            own.settle(parent, &now)
        };

        // The VM can still switch to the empty one.
        assert!(!settle(&mut parent, "", ParentNow::Unknown));
        assert_eq!(parent, before);
        assert!(new.exists());
        fs::remove_file(&new).unwrap();

        // Without its process, it cannot.
        assert!(!settle(&mut parent, "", ParentNow::Ended));
        assert_eq!(parent, before);
        assert!(!new.exists());

        assert!(settle(&mut parent, "data", ParentNow::Ended));
        assert_eq!(parent.disks[0].overlay.as_ref(), Some(&new));
        assert!(new.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn overlays_are_numbered_and_unused_ones_are_removed() {
        let directory = env::temp_dir().join(format!("kiln-new-overlays-{}", process::id()));
        fs::create_dir(&directory).unwrap();
        let path = |name: &str| directory.join(name);
        fs::write(path("web.overlay.1"), "somebody else's").unwrap();
        // The number is from an earlier fork.
        let mut parent = spec(&path("web.overlay.7"));
        let names = &mut OverlayNames::default();

        let mut own = NewOverlays::default();
        let sent = own.create(&parent, None, names).unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent["disk0"].overlay, Some(path("web.overlay.2")));
        let mut of_child = NewOverlays::default();
        of_child.create(&parent, None, names).unwrap();

        // The process can report arbitrary values, but none of them reach the spec.
        let mut now = parent.clone();
        now.disks[0].overlay = Some("/etc/shadow".into());
        now.disks[0].layers.clear();
        assert!(!own.settle(&mut parent, &ParentNow::Uses(now.clone().into())));
        assert_eq!(parent, spec(&path("web.overlay.7")));
        assert!(!path("web.overlay.2").exists());

        let mut own = NewOverlays::default();
        own.create(&parent, None, names).unwrap();
        now.disks[0].overlay = Some(path("web.overlay.4"));
        assert!(own.settle(&mut parent, &ParentNow::Uses(now.clone().into())));
        assert_eq!(parent.disks[0].overlay, Some(path("web.overlay.4")));
        let layers = [PathBuf::from("/first"), path("web.overlay.7")];
        assert_eq!(parent.disks[0].layers, layers);
        assert!(path("web.overlay.4").exists());

        // Another client has forked the VM meanwhile.
        let mut own = NewOverlays::default();
        own.create(&parent, None, names).unwrap();
        now.disks[0].overlay = Some(path("web.overlay.6"));
        now.disks[0].layers = vec![path("web.overlay.5")];
        assert!(own.settle(&mut parent.clone(), &ParentNow::Uses(now.into())));
        assert!(path("web.overlay.5").exists());

        let mut child = parent.clone();
        of_child.describe(&mut child);
        of_child.keep();
        assert_eq!(child.disks[0].overlay, Some(path("web.overlay.3")));
        assert_eq!(child.disks[0].layers, layers);
        assert_eq!(child.disks[1], parent.disks[1]);
        assert!(path("web.overlay.3").exists());
        fs::remove_dir_all(directory).unwrap();
    }
}
