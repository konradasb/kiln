//! The overlays that a VM uses after a fork.
//!
//! The process of the VM decides which new overlays it uses: a disk without writes since the last
//! fork keeps its overlay. A running process reports the result. After its end, the overlays
//! themselves show it, because a fork freezes the old one, and the header of each overlay
//! identifies the content below it.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use kiln_error_codes::ErrorCode;
use kiln_spec::{DiskSpec, VmSpec, descriptor_in};
use kiln_vmm::OverlayPosition;

use crate::failure::Failure;
use crate::runtime_directory::Overlays;

/// What is known about the disks of a VM.
#[derive(Debug)]
pub(in crate::background) enum VmNow {
    /// Its process has reported this spec.
    Uses(Box<VmSpec>),
    /// Its process has ended, and can no longer change an overlay.
    Ended,
}

/// Overlays that a VM may use, but that are not in its recorded spec.
#[derive(Clone, Copy, Debug)]
pub(in crate::background) enum Candidates<'overlays> {
    /// New overlays, above the recorded one.
    Above(&'overlays Overlays),
    /// The overlays of the parent, below the recorded one.
    Below(&'overlays Overlays),
}

impl Candidates<'_> {
    /// Records in the spec of a VM which of these overlays its disks use. From the spec that the
    /// process reports, this function uses only the choice between them. Returns the others. A
    /// process that still has the request of a killed command can use them later.
    ///
    /// # Errors
    ///
    /// Fails without a change if an overlay cannot be read.
    pub(in crate::background) fn settle(
        self,
        recorded: &mut VmSpec,
        now: &VmNow,
    ) -> Result<Overlays, Failure> {
        let (Self::Above(overlays) | Self::Below(overlays)) = self;
        let mut disks = recorded.disks.clone();
        let mut unused = Overlays::new();
        for disk in &mut disks {
            let id = disk.id.clone().unwrap_or_default();
            let (Some(current), Some(paths)) = (disk.overlay.clone(), overlays.get(&id)) else {
                continue;
            };
            let is_new = |path: &&PathBuf| **path != current && !disk.layers.contains(path);
            let mut paths: Vec<_> = paths.iter().filter(is_new).cloned().collect();
            let used = match now {
                VmNow::Uses(spec) => {
                    let reported = spec.disks.iter().find(|now| now.id == disk.id);
                    take_reported(&mut paths, reported)
                }
                VmNow::Ended => self.take_used(&mut paths, &current)?,
            };
            for path in used {
                match self {
                    Self::Above(_) => disk.layers.extend(disk.overlay.replace(path)),
                    Self::Below(_) => disk.layers.push(path),
                }
            }
            if !paths.is_empty() {
                unused.insert(id, paths);
            }
        }
        recorded.disks = disks;
        Ok(unused)
    }

    /// Takes the used overlays from `paths`, after the end of the process. Returns them from the
    /// lowest to the highest.
    fn take_used(self, paths: &mut Vec<PathBuf>, current: &Path) -> Result<Vec<PathBuf>, Failure> {
        let mut used = Vec::new();
        let Some(mut last) = position_of(current)? else {
            return Ok(used);
        };
        let mut positions = Vec::new();
        for path in &*paths {
            positions.push((path.clone(), position_of(path)?));
        }
        loop {
            let is_next = |position: &Option<OverlayPosition>| match (self, position) {
                (Self::Above(_), Some(position)) => {
                    last.is_frozen() && position.is_on_top_of(&last)
                }
                (Self::Below(_), Some(position)) => {
                    position.is_frozen() && last.is_on_top_of(position)
                }
                (_, None) => false,
            };
            let index = positions.iter().position(|(_, position)| is_next(position));
            let Some((path, Some(position))) = index.map(|index| positions.swap_remove(index))
            else {
                break;
            };
            used.push(path);
            last = position;
        }
        if let Self::Below(_) = self {
            used.reverse();
        }
        paths.retain(|path| !used.contains(path));
        Ok(used)
    }
}

/// Checks before a fork that the guest writes to the recorded overlays, or to those in `new` that an
/// interrupted fork has left. A frozen overlay without a known successor means that a client of the
/// API has forked the VM. The records of another fork would then lack a layer, and neither the VM
/// nor its children could start again.
///
/// The name of the successor is known only to the process of the VM, which the guest may have
/// compromised, so it is not recorded.
///
/// # Errors
///
/// Fails if the current overlay of a disk is unknown.
pub(super) fn check_overlays(recorded: &VmSpec, new: &Overlays) -> Result<(), Failure> {
    for disk in &recorded.disks {
        // The number of a descriptor was only valid for the request that created the VM.
        let Some(overlay) = disk
            .overlay
            .as_ref()
            .filter(|path| descriptor_in(path).is_none())
        else {
            continue;
        };
        let id = disk.id.clone().unwrap_or_default();
        let mut paths = new.get(&id).cloned().unwrap_or_default();
        let used = Candidates::Above(new).take_used(&mut paths, overlay)?;
        let current = used.last().unwrap_or(overlay);
        if position_of(current)?.is_some_and(|position| position.is_frozen()) {
            return Err(Failure {
                code: ErrorCode::OverlayNotUsable,
                detail: format!(
                    "a client of the API has forked the VM, so the disk `{id}` has another overlay \
                     than {}, and Kiln does not know its path",
                    current.display()
                ),
                fix: Some(
                    "fork the VM with this client, or save it with `kiln snapshot create \
                     --with-disks`, and fork a VM that is restored from this snapshot"
                        .to_owned(),
                ),
            });
        }
    }
    Ok(())
}

/// Takes the overlays from `paths` that a process reports for a disk, from the lowest to the
/// highest.
fn take_reported(paths: &mut Vec<PathBuf>, reported: Option<&DiskSpec>) -> Vec<PathBuf> {
    let mut used = Vec::new();
    let reported = reported.into_iter();
    for path in reported.flat_map(|disk| disk.layers.iter().chain(&disk.overlay)) {
        if let Some(index) = paths.iter().position(|other| other == path) {
            used.push(paths.remove(index));
        }
    }
    used
}

/// Removes overlays that no VM uses. A failure is only a warning.
pub(in crate::background) fn remove_overlays(overlays: &Overlays) {
    for path in overlays.values().flatten() {
        if let Err(error) = fs::remove_file(path)
            && error.kind() != ErrorKind::NotFound
        {
            log::warn!("cannot remove {}: {error}", path.display());
        }
    }
}

/// Takes those overlays that are also in `others`, and that no VM has used yet. An interrupted
/// switch to a new overlay leaves one with a header.
pub(super) fn take_blank(overlays: &mut Overlays, others: &Overlays) -> Overlays {
    let mut blank = Overlays::new();
    for (id, paths) in &mut *overlays {
        let others = others.get(id);
        let is_blank = |path: &mut PathBuf| {
            others.is_some_and(|others| others.contains(path))
                && matches!(position_of(path), Ok(None))
        };
        blank.insert(id.clone(), paths.extract_if(.., is_blank).collect());
    }
    overlays.retain(|_, paths| !paths.is_empty());
    blank
}

/// Reads the position of an overlay. Returns `None` if no VM has used the file, or if it does not
/// exist.
fn position_of(path: &Path) -> Result<Option<OverlayPosition>, Failure> {
    let failed = |reason: String| Failure {
        code: ErrorCode::OverlayNotUsable,
        detail: format!(
            "cannot read the overlay {} to find the current one of its disk: {reason}",
            path.display()
        ),
        fix: None,
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error.to_string())),
    };
    OverlayPosition::read(&file).map_err(|error| failed(error.to_string()))
}

#[cfg(test)]
mod tests {
    use kiln_test_files::TestDirectory;
    use serde_json::json;

    use super::*;
    use crate::background::interruptions::simulated_vm::write_header;

    /// Returns a spec with a disk that has these layers and this overlay.
    fn spec(layers: &[PathBuf], overlay: &Path) -> VmSpec {
        let disk = json!({ "id": "disk0", "path": "/disk", "overlay": overlay, "layers": layers });
        serde_json::from_value(json!({ "disks": [disk] })).unwrap()
    }

    /// Returns overlays of the only disk.
    fn overlays(paths: &[&PathBuf]) -> Overlays {
        let paths = paths.iter().map(|path| (*path).clone()).collect();
        Overlays::from([("disk0".to_owned(), paths)])
    }

    #[test]
    fn a_process_only_chooses_between_known_overlays() {
        let [old, one, two] = ["/web", "/web.1", "/web.2"].map(PathBuf::from);
        let new = overlays(&[&two, &one]);
        let settled = |reported: VmSpec| {
            let mut recorded = spec(&["/first".into()], &old);
            let now = VmNow::Uses(Box::new(reported));
            let unused = Candidates::Above(&new).settle(&mut recorded, &now);
            (recorded, unused.unwrap())
        };
        let first = PathBuf::from("/first");
        let unchanged = spec(std::slice::from_ref(&first), &old);
        for reported in [
            spec(&[], Path::new("/etc/shadow")),
            spec(&[], &old),
            VmSpec::default(),
        ] {
            assert_eq!(settled(reported), (unchanged.clone(), new.clone()));
        }
        // The request of a killed command and another one were handled one after the other.
        let now = spec(&[first.clone(), old.clone(), one.clone()], &two);
        assert_eq!(settled(now.clone()), (now, Overlays::new()));
        let now = spec(&[first, old.clone()], &one);
        assert_eq!(settled(now.clone()), (now, overlays(&[&two])));
    }

    #[test]
    fn a_frozen_overlay_shows_the_switch_to_the_next_one() {
        let files = TestDirectory::new("settled-overlays");
        let [old, one, two, other] = ["0", "1", "2", "3"].map(|name| files.join(name));
        let new = overlays(&[&two, &other, &one]);
        let settled = || {
            let mut recorded = spec(&[], &old);
            let unused = Candidates::Above(&new).settle(&mut recorded, &VmNow::Ended);
            (recorded, unused.unwrap())
        };
        write_header(&old, 1, 0, false);
        write_header(&one, 2, 1, false);
        // The process was killed after it had created the overlay, and before the switch.
        assert_eq!(settled(), (spec(&[], &old), new.clone()));
        write_header(&old, 1, 0, true);
        fs::write(&other, "").unwrap();
        let first = spec(std::slice::from_ref(&old), &one);
        assert_eq!(settled(), (first, overlays(&[&two, &other])));
        write_header(&one, 2, 1, true);
        write_header(&two, 3, 2, false);
        write_header(&other, 4, 9, false);
        let second = spec(&[old.clone(), one.clone()], &two);
        assert_eq!(settled(), (second, overlays(&[&other])));

        fs::write(&one, "no overlay, but longer than nothing").unwrap();
        let failed = Candidates::Above(&new).settle(&mut spec(&[], &old), &VmNow::Ended);
        assert_eq!(failed.unwrap_err().code, ErrorCode::OverlayNotUsable);
    }

    #[test]
    fn a_frozen_overlay_without_a_successor_prevents_another_fork() {
        let files = TestDirectory::new("unknown-overlays");
        let [old, one, other] = ["0", "1", "2"].map(|name| files.join(name));
        let recorded = spec(&["/first".into()], &old);
        let check = |new: &Overlays| check_overlays(&recorded, new).map_err(|error| error.code);
        let new = overlays(&[&other, &one]);
        // The VM has never run.
        assert_eq!(check(&Overlays::new()), Ok(()));
        write_header(&old, 1, 0, false);
        assert_eq!(check(&Overlays::new()), Ok(()));
        write_header(&old, 1, 0, true);
        assert_eq!(check(&Overlays::new()), Err(ErrorCode::OverlayNotUsable));
        assert_eq!(check(&new), Err(ErrorCode::OverlayNotUsable));
        // The process has executed the request of a killed command.
        write_header(&one, 2, 1, false);
        assert_eq!(check(&new), Ok(()));
        write_header(&one, 2, 1, true);
        assert_eq!(check(&new), Err(ErrorCode::OverlayNotUsable));
        // The path of a descriptor has no meaning in this process.
        check_overlays(&spec(&[], Path::new("/dev/fd/0")), &new).unwrap();
    }

    #[test]
    fn a_child_has_the_frozen_overlay_of_its_parent() {
        let files = TestDirectory::new("overlays-of-child");
        let [parent, child] = ["parent", "child"].map(|name| files.join(name));
        let of_parent = overlays(&[&parent]);
        let settled = |now| {
            let mut recorded = spec(&[], &child);
            Candidates::Below(&of_parent)
                .settle(&mut recorded, &now)
                .unwrap();
            recorded
        };
        write_header(&parent, 1, 0, true);
        write_header(&child, 2, 1, false);
        let layered = spec(std::slice::from_ref(&parent), &child);
        assert_eq!(settled(VmNow::Ended), layered);
        assert_eq!(settled(VmNow::Uses(Box::new(layered.clone()))), layered);
        // The guest had written nothing since the last fork, so the parent kept its overlay.
        write_header(&child, 2, 0, false);
        assert_eq!(settled(VmNow::Ended), spec(&[], &child));
    }
}
