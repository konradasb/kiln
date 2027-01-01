//! Snapshots that contain the writes of the guest to its disks.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use kiln_error_codes::ErrorCode;
use kiln_snapshot::{DiskContents, SavedDisk, SnapshotId};
use kiln_spec::{MemoryLoad, SavedClock, SpecOverrides, VmSpec};
use kiln_vmm::{Action, RestoreError, SavedVm, SnapshotFiles, Vm, merge_snapshots};
use serde_json::{Value, json};

use crate::lazy_restore::vm_with_file;
use crate::overlays::{READ, empty_disk, serving, start, write};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, outcome, save_paused};
use crate::vsock::ask;

/// The ID of the writable disk.
pub(crate) const DISK: &str = "disk1";

/// Writes from a guest with direct I/O, without a flush.
pub(crate) fn change(socket: &Path, text: &str) {
    let answer = ask(socket, &write(text));
    assert!(answer.ends_with("exit 0\n"), "{answer}");
}

pub(crate) fn content(socket: &Path) -> String {
    ask(socket, READ).replace("\nexit 0\n", "")
}

/// Returns a VM that tracks changes, and whose second disk has a temporary overlay.
pub(crate) fn temporary(base: &Path, overlays: &Path, socket: &Path) -> VmSpec {
    let mut spec = serving(base, Path::new("/unused"), socket);
    spec.disks[1].overlay = None;
    spec.disks[1].temporary_overlay = Some(overlays.to_owned());
    spec.memory.track_changes = true;
    spec
}

impl Directory {
    /// Creates the files of a snapshot with the disk.
    pub(crate) fn files_with_disk(&self, parent: Option<SnapshotId>) -> SnapshotFiles {
        let files = parent.map_or_else(|| self.files(), |parent| self.incremental_files(parent));
        SnapshotFiles {
            disks: BTreeMap::from([(DISK.to_owned(), File::create(self.disk()).unwrap())]),
            ..files
        }
    }

    /// Returns the path of the file with the data of the disk.
    pub(crate) fn disk(&self) -> std::path::PathBuf {
        self.0.join(SavedDisk::file_name(DISK))
    }
}

/// Creates a snapshot with the disk. Returns the snapshot, its ID and the size of the disk data.
pub(crate) fn save(
    vm: &mut Vm,
    name: &str,
    parent: Option<SnapshotId>,
) -> (Directory, SnapshotId, DiskContents) {
    let directory = Directory::new(name);
    vm.save(directory.files_with_disk(parent)).unwrap();
    let description = outcome(vm).unwrap();
    assert_eq!(description.disks.len(), 1);
    (directory, description.id, description.disks[0].contents)
}

/// Restores a snapshot with these overrides.
pub(crate) fn restore(
    directory: &Directory,
    parents: &[&Directory],
    overrides: Value,
) -> Result<Vm, RestoreError> {
    let parents = parents.iter().map(|parent| parent.0.clone());
    let saved = SavedVm::open(&directory.0).unwrap();
    let mut saved = saved.with_parents(parents.collect());
    let overrides = SpecOverrides::from_value(overrides).unwrap();
    saved.override_spec(&overrides).unwrap();
    let mut vm = saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None)?;
    vm.act(Action::Resume).unwrap();
    Ok(vm)
}

#[test]
#[ignore = "needs a lab host"]
fn many_guests_are_restored_from_one_with_a_temporary_overlay() {
    let base = empty_disk("template-base");
    let directory = Directory::new("template");
    let at = |name: &str| directory.0.join(name);
    let overlays = at("overlays");
    fs::create_dir(&overlays).unwrap();
    let mut vm = start(temporary(base.path(), &overlays, &at("template")));
    change(&at("template"), "prepare");
    // A snapshot without this disk would lose its data, so it is refused.
    let refused = vm.save(Directory::new("no-disk").files()).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::DiskNotSaveable, "{refused}");
    let (saved, _, contents) = save(&mut vm, "template-snapshot", None);
    assert_eq!(contents, DiskContents::Full);
    // The parent continues, and the restored guests do not see its writes.
    change(&at("template"), "goes_on");

    let names = ["one", "two", "three"];
    let mut vms = names.map(|name| {
        let overrides = json!({ "name": name, "vsock": { "socket": at(name) } });
        restore(&saved, &[], overrides).unwrap()
    });
    for name in names {
        assert_eq!(content(&at(name)), "prepare");
        change(&at(name), &format!("{name:_<7}"));
    }
    for name in names {
        assert_eq!(content(&at(name)), format!("{name:_<7}"));
    }
    assert_eq!(content(&at("template")), "goes_on");
    // A full snapshot of a restored VM does not depend on the first one.
    let (own, _, contents) = save(&mut vms[0], "own-snapshot", None);
    assert_eq!(contents, DiskContents::Full);
    drop((vms, vm, saved));
    let _ = fs::remove_file(at("one"));
    let _vm = restore(&own, &[], json!({})).unwrap();
    assert_eq!(content(&at("one")), "one____");
    assert_eq!(fs::read(base.path()).unwrap(), vec![0; 1 << 20]);
}

#[test]
#[ignore = "needs a lab host"]
fn each_snapshot_of_a_chain_has_its_version_of_the_disk() {
    let base = empty_disk("chain-base");
    let directory = Directory::new("chain");
    let socket = directory.0.join("socket");
    let mut vm = start(temporary(base.path(), &directory.0, &socket));
    let big = "busybox dd if=/dev/urandom of=/dev/vdb bs=64k seek=1 count=8 oflag=direct 2>&1";
    assert!(ask(&socket, big).ends_with("exit 0\n"));
    change(&socket, "first__");
    let (first, first_id, _) = save(&mut vm, "chain-1", None);
    change(&socket, "second_");
    let (second, second_id, contents) = save(&mut vm, "chain-2", Some(first_id));
    assert_eq!(contents, DiskContents::Changes);
    let size = |snapshot: &Directory| fs::metadata(snapshot.disk()).unwrap().blocks() * 512;
    assert!(size(&first) >= 512 << 10, "{}", size(&first));
    assert!(size(&second) <= 64 << 10, "{}", size(&second));
    let (third, third_id, contents) = save(&mut vm, "chain-3", Some(second_id));
    assert_eq!(contents, DiskContents::Unchanged);
    change(&socket, "later__");
    drop(vm);

    let refused = restore(&second, &[], json!({})).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::SnapshotParentMissing);
    for (snapshot, parents, expected) in [
        (&first, &[][..], "first__"),
        (&second, &[&first], "second_"),
        (&third, &[&first, &second], "second_"),
    ] {
        let _ = fs::remove_file(&socket);
        let mut vm = restore(snapshot, parents, json!({})).unwrap();
        assert_eq!(content(&socket), expected);
        if expected == "first__" {
            continue;
        }
        change(&socket, "restord");
        let id = if parents.len() == 1 {
            second_id
        } else {
            third_id
        };
        let (next, _, contents) = save(&mut vm, "chain-next", Some(id));
        assert_eq!(contents, DiskContents::Changes);
        drop(vm);
        let _ = fs::remove_file(&socket);
        let all: Vec<_> = parents.iter().copied().chain([snapshot]).collect();
        let _vm = restore(&next, &all, json!({})).unwrap();
        assert_eq!(content(&socket), "restord");
    }

    let [everything, changes] = ["chain-everything", "chain-changes"].map(Directory::unmade);
    let parents = [first.0.clone(), second.0.clone()];
    let merged = merge_snapshots(&third.0, &parents, None, &everything.0, || true).unwrap();
    assert_eq!(merged.disks[0].contents, DiskContents::Full);
    let merged = merge_snapshots(&third.0, &parents, Some(first_id), &changes.0, || true).unwrap();
    assert_eq!(merged.disks[0].contents, DiskContents::Changes);
    // The guest has not written to the disk since the second snapshot.
    let unchanged = Directory::unmade("chain-unchanged");
    let merged = merge_snapshots(&third.0, &[], Some(second_id), &unchanged.0, || true).unwrap();
    assert_eq!(merged.disks[0].contents, DiskContents::Unchanged);
    let sum = "busybox md5sum /dev/vdb";
    let mut sums = Vec::new();
    for (snapshot, parents) in [
        (&third, &[&first, &second][..]),
        (&everything, &[]),
        (&changes, &[&first]),
        (&unchanged, &[&first, &second]),
    ] {
        let _ = fs::remove_file(&socket);
        let _vm = restore(snapshot, parents, json!({})).unwrap();
        assert_eq!(content(&socket), "second_");
        sums.push(ask(&socket, sum));
    }
    assert!(sums.iter().all(|other| *other == sums[0]), "{sums:?}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_disk_can_have_a_persistent_overlay() {
    let base = empty_disk("kept-base");
    let directory = Directory::new("kept");
    let at = |name: &str| directory.0.join(name);
    let mut vm = start(serving(base.path(), &at("overlay"), &at("socket")));
    change(&at("socket"), "earlier");
    // The client decides whether the snapshot contains the disk.
    let without = Directory::new("kept-without");
    vm.save(without.files()).unwrap();
    assert_eq!(outcome(&mut vm).unwrap().disks, []);
    let (saved, ..) = save(&mut vm, "kept-snapshot", None);
    let mut files = Directory::new("kept-wrong").files_with_disk(None);
    let file = files.disks.remove(DISK).unwrap();
    files.disks.insert("disk0".to_owned(), file);
    let refused = vm.save(files).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::DiskNotSaveable, "{refused}");
    change(&at("socket"), "goes_on");

    // The overlay of the first VM cannot be used, whether it still exists or not.
    let other = |overlay: &str| {
        json!({
            "vsock": { "socket": at("other") },
            "disks": { DISK: { "overlay": at(overlay) } },
        })
    };
    let refused = restore(&saved, &[], other("overlay")).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::DiskInUse, "{refused}");
    drop(vm);
    let refused = restore(&saved, &[], other("overlay")).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::OverlayNotUsable, "{refused}");
    assert!(refused.fix().unwrap().contains("overrides"));

    let mut vm = restore(&saved, &[], other("new")).unwrap();
    assert_eq!(content(&at("other")), "earlier");
    change(&at("other"), "changed");
    // The spec is sufficient to start the VM again.
    let spec = vm.spec().clone();
    assert_eq!(spec.disks[1].layers, [saved.disk()]);
    // The stop writes all data to the overlay, including data without a flush of the guest.
    vm.kill();
    drop(vm);
    let refused = restore(&saved, &[], other("new")).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::OverlayNotUsable, "{refused}");
    let _ = fs::remove_file(at("other"));
    let _vm = start(spec);
    assert_eq!(content(&at("other")), "changed");
}

#[test]
#[ignore = "needs a lab host"]
fn a_damaged_layer_of_a_snapshot_is_named() {
    let base = empty_disk("damaged-layer-base");
    let directory = Directory::new("damaged-layer");
    let socket = directory.0.join("socket");
    let mut vm = start(temporary(base.path(), &directory.0, &socket));
    change(&socket, "earlier");
    let (full, id, _) = save(&mut vm, "damaged-layer-full", None);
    change(&socket, "goes_on");
    let (newest, ..) = save(&mut vm, "damaged-layer-newest", Some(id));
    vm.kill();
    drop(vm);
    for damaged in [&full, &newest] {
        let complete = fs::read(damaged.disk()).unwrap();
        fs::write(damaged.disk(), &complete[..complete.len() / 2]).unwrap();
        let error = restore(&newest, &[&full], json!({})).unwrap_err();
        assert_eq!(error.code(), ErrorCode::OverlayNotUsable, "{error}");
        let path = damaged.disk();
        assert!(
            error.to_string().contains(path.to_str().unwrap()),
            "{error}"
        );
        fs::write(path, complete).unwrap();
    }
    let _ = fs::remove_file(&socket);
    let _vm = restore(&newest, &[&full], json!({})).unwrap();
    assert_eq!(content(&socket), "goes_on");
}

#[test]
#[ignore = "needs a lab host"]
fn a_disk_of_another_snapshot_is_refused() {
    let base = empty_disk("other-snapshot-base");
    let directory = Directory::new("other-snapshot");
    let socket = directory.0.join("socket");
    let mut vm = start(temporary(base.path(), &directory.0, &socket));
    change(&socket, "earlier");
    let (first, id, _) = save(&mut vm, "other-snapshot-first", None);
    // The disk is unchanged in this snapshot, and has the same contents.
    let (unchanged, _, contents) = save(&mut vm, "other-snapshot-unchanged", Some(id));
    assert_eq!(contents, DiskContents::Unchanged);
    change(&socket, "goes_on");
    let (second, ..) = save(&mut vm, "other-snapshot-second", None);
    vm.kill();
    drop(vm);
    let own = fs::read(first.disk()).unwrap();
    fs::copy(second.disk(), first.disk()).unwrap();
    let error = restore(&first, &[], json!({})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::OverlayNotUsable, "{error}");
    let path = first.disk();
    assert!(
        error.to_string().contains(path.to_str().unwrap()),
        "{error}"
    );
    fs::write(path, own).unwrap();
    let _ = fs::remove_file(&socket);
    let _vm = restore(&unchanged, &[&first], json!({})).unwrap();
    assert_eq!(content(&socket), "earlier");
}

/// Returns the number of dirty pages of a file in the page cache.
fn unwritten_pages(path: &Path) -> u64 {
    let mut fincore = Command::new("fincore");
    let fincore = fincore.args(["--noheadings", "--output", "DIRTY_PAGES"]);
    let output = fincore.arg(path).output().unwrap();
    let count = String::from_utf8(output.stdout).unwrap();
    count.trim().parse().unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_makes_its_excluded_disks_durable() {
    let socket = ScratchFile::new("durable-socket");
    let disk = ScratchFile::on_storage("durable-disk");
    File::create(disk.path()).unwrap().set_len(8 << 20).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    vm.act(Action::Resume).unwrap();
    // The guest does not request a flush.
    let write = "busybox dd if=/tmp/file of=/dev/vdb bs=1M count=4 oflag=direct conv=notrunc";
    assert!(ask(socket.path(), write).ends_with("\nexit 0\n"));
    vm.act(Action::Pause).unwrap();
    assert!(unwritten_pages(disk.path()) > 0);
    let _snapshot = save_paused(&mut vm, "durable");
    assert_eq!(unwritten_pages(disk.path()), 0);
}
