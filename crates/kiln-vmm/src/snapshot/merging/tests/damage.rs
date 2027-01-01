//! Snapshots with one damaged file, each opened like in a restore.

use super::test_disk::{SECTORS, TestDisk, contents_of};
use super::*;

/// The file of the disk.
const DISK_FILE: &str = "disk-disk0";

/// What happens to a file.
#[derive(Clone, Copy, Debug)]
enum Damage {
    /// The last byte is missing.
    Shortened,
    /// The second half is missing.
    Halved,
    /// The file has one more byte.
    Extended,
    /// The file is empty.
    Empty,
    /// All bytes are zeros.
    Zeros,
    /// The file does not exist.
    Missing,
    /// A directory has the name of the file.
    Directory,
    /// The file is from a snapshot of another VM.
    OfOtherVm,
}

const ALL: [Damage; 8] = [
    Damage::Shortened,
    Damage::Halved,
    Damage::Extended,
    Damage::Empty,
    Damage::Zeros,
    Damage::Missing,
    Damage::Directory,
    Damage::OfOtherVm,
];

/// What a restore does with a snapshot with a damaged file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Effect {
    /// It fails with this error, which names the file.
    Refused(ErrorCode),
    /// It fails, because a file of another snapshot leads to a missing ancestor.
    ParentMissing,
    /// It succeeds, because nothing that it needs has changed.
    None,
    /// It succeeds with other contents, because the memory has no checksum.
    Undetected,
}

/// Returns the expected effect. `is_newest` is whether the file is in the restored snapshot, and
/// not in an ancestor.
fn expected_effect(name: &str, damage: Damage, is_newest: bool) -> Effect {
    use ErrorCode::{DiskNotOpened, OverlayNotUsable, SnapshotDamaged, SnapshotNotRead};
    match (name, damage) {
        (STATE_FILE, Damage::OfOtherVm) if !is_newest => Effect::ParentMissing,
        // Only the description of an ancestor is read, which is the first line.
        (STATE_FILE, Damage::Shortened | Damage::Extended) if !is_newest => Effect::None,
        (MEMORY_FILE, Damage::Zeros | Damage::OfOtherVm) => Effect::Undetected,
        // The last sectors are in no layer.
        (DISK_FILE, Damage::Shortened | Damage::Extended) => Effect::None,
        (DISK_FILE, Damage::Missing) => Effect::Refused(DiskNotOpened),
        (DISK_FILE, _) => Effect::Refused(OverlayNotUsable),
        // Without its first line, a state file could have any type.
        (STATE_FILE, Damage::Halved | Damage::Zeros) | (_, Damage::Missing | Damage::Directory) => {
            Effect::Refused(SnapshotNotRead)
        }
        _ => Effect::Refused(SnapshotDamaged),
    }
}

/// Creates a full snapshot and two incremental ones, from the oldest to the newest. Their IDs, the
/// contents, and the first changed page follow from the numbers.
fn family(name: &str, first: u8, page: usize) -> (Snapshots, Vec<PathBuf>) {
    let snapshots = Snapshots::new(name);
    let mut disk = TestDisk::on_top(Vec::new());
    let mut parent = None;
    let mut paths = Vec::new();
    for (number, sector) in (first..).zip(0..3) {
        disk.write(sector, number);
        let pages = array::from_fn(|changed| {
            let is_saved = parent.is_none() || changed == page + sector;
            is_saved.then_some(number)
        });
        paths.push(disk.save_in(&snapshots, number, parent, pages));
        parent = Some(number);
    }
    (snapshots, paths)
}

/// Damages a file. `other` is the corresponding one of another VM.
fn apply(damage: Damage, file: &Path, other: &Path) {
    let content = fs::read(file).unwrap();
    let size = content.len();
    fs::remove_file(file).unwrap();
    match damage {
        Damage::Shortened => fs::write(file, &content[..size - 1]).unwrap(),
        Damage::Halved => fs::write(file, &content[..size / 2]).unwrap(),
        Damage::Extended => fs::write(file, [&content[..], &[0]].concat()).unwrap(),
        Damage::Empty => fs::write(file, []).unwrap(),
        Damage::Zeros => fs::write(file, vec![0; size]).unwrap(),
        Damage::Missing => {}
        Damage::Directory => fs::create_dir(file).unwrap(),
        Damage::OfOtherVm => drop(fs::copy(other, file).unwrap()),
    }
}

#[test]
fn a_damaged_file_is_named_or_has_no_effect() {
    let (_others, others) = family("damage-other", 11, 2);
    for (position, other) in others.iter().enumerate() {
        for name in [STATE_FILE, MEMORY_FILE, CHANGED_PAGES_FILE, DISK_FILE] {
            for damage in ALL {
                let (_snapshots, paths) = family("damage", 1, 0);
                let (newest, parents) = paths.split_last().unwrap();
                let (intact, _) = contents_of(newest, parents).unwrap();
                let file = paths[position].join(name);
                if !file.exists() {
                    // A full snapshot has no set of changed pages.
                    continue;
                }
                apply(damage, &file, &other.join(name));
                let effect = match contents_of(newest, parents) {
                    Ok((values, _)) if values == intact => Effect::None,
                    Ok(_) => Effect::Undetected,
                    Err(error) if error.code() == ErrorCode::SnapshotParentMissing => {
                        Effect::ParentMissing
                    }
                    Err(error) => {
                        let message = error.to_string();
                        let path = match (name, damage) {
                            // The lowest layer matches the disk, but the next one does not match.
                            (DISK_FILE, Damage::OfOtherVm) => paths[position.max(1)].join(name),
                            // The state contains the checksum of this file.
                            (STATE_FILE, Damage::OfOtherVm) => newest.join(CHANGED_PAGES_FILE),
                            _ => file,
                        };
                        let path = path.to_str().unwrap();
                        assert!(message.contains(path), "{damage:?} of {path}: {message}");
                        Effect::Refused(error.code())
                    }
                };
                let expected = expected_effect(name, damage, position + 1 == others.len());
                assert_eq!(effect, expected, "{damage:?} of `{name}` in {position}");
            }
        }
    }
}

/// Opens a snapshot like a restore, and returns the error, which must name the file.
fn refusal(path: &Path, parents: &[PathBuf], file: &Path) -> SnapshotMergeError {
    let Err(error) = contents_of(path, parents) else {
        panic!("{} is not refused", file.display());
    };
    let message = error.to_string();
    assert!(message.contains(file.to_str().unwrap()), "{message}");
    error
}

#[test]
fn a_changed_byte_of_a_state_file_is_detected() {
    let (_snapshots, paths) = family("changed-bytes", 1, 0);
    let (newest, parents) = paths.split_last().unwrap();
    for path in &paths {
        let file = path.join(STATE_FILE);
        let content = fs::read(&file).unwrap();
        let description = content.iter().position(|byte| *byte == b'\n').unwrap();
        // Nothing depends on the machine state of an ancestor.
        let end = if path == newest {
            content.len()
        } else {
            description
        };
        for index in 0..end {
            let mut changed = content.clone();
            // This bit does not change the case of a letter.
            changed[index] ^= 1;
            fs::write(&file, &changed).unwrap();
            refusal(newest, parents, &file);
        }
        fs::write(&file, &content).unwrap();
    }
}

/// Replaces the file of the disk in a snapshot by that of another one. Checks that a restore and a
/// merge of `newest` and its parents refuse the file, and restores it.
fn check_exchanged_disk(newest: &Path, parents: &[PathBuf], changed: &Path, other: &Path) {
    let file = changed.join(DISK_FILE);
    let own = fs::read(&file).unwrap();
    fs::copy(other.join(DISK_FILE), &file).unwrap();
    let error = refusal(newest, parents, &file);
    assert_eq!(error.code(), ErrorCode::OverlayNotUsable);
    let merged = newest.with_extension("refused");
    let error = merge_snapshots(newest, parents, None, &merged, || true).unwrap_err();
    assert_eq!(error.code(), ErrorCode::OverlayNotUsable);
    let message = error.to_string();
    assert!(message.contains(file.to_str().unwrap()), "{message}");
    assert!(!merged.exists());
    fs::write(&file, own).unwrap();
    contents_of(newest, parents).unwrap();
}

#[test]
fn a_disk_of_another_snapshot_is_refused() {
    let snapshots = Snapshots::new("other-disk");
    let mut disk = TestDisk::on_top(Vec::new());
    disk.write(0, 1);
    let full = disk.save_in(&snapshots, 1, None, [Some(1); PAGES]);
    let (_, mut restored) = contents_of(&full, &[]).unwrap();
    restored.overlay.count_changes_since_restore(0);
    let save = |disk: &mut TestDisk, number, parent: Option<u8>| {
        disk.write(1, number);
        let page = parent.is_none().then_some(number);
        disk.save_in(&snapshots, number, parent, [page; PAGES])
    };
    let parents = [full.clone()];

    // Both layers match the parent.
    let one = save(&mut disk, 2, Some(1));
    let other = save(&mut restored, 3, Some(1));
    check_exchanged_disk(&one, &parents, &one, &other);

    // Both layers match the base.
    let later = save(&mut restored, 4, None);
    check_exchanged_disk(&full, &[], &full, &later);
}

#[test]
fn the_disk_of_an_unchanged_or_grown_snapshot_is_verified() {
    let snapshots = Snapshots::new("no-sectors");
    let mut disk = TestDisk::on_top(Vec::new());
    disk.write(0, 1);
    let full = disk.save_in(&snapshots, 1, None, [Some(1); PAGES]);
    let mut other = TestDisk::on_top(Vec::new());
    other.write(0, 2);
    let other = other.save_in(&snapshots, 2, None, [Some(2); PAGES]);

    // This snapshot has no layer of its own, so the full one is the highest.
    let unchanged = disk.save_in(&snapshots, 3, Some(1), [None; PAGES]);
    assert_eq!(
        read(&unchanged).0.disks[0].contents,
        DiskContents::Unchanged
    );
    let parents = [full.clone()];
    check_exchanged_disk(&unchanged, &parents, &full, &other);

    // A grown disk has a layer without sectors, but with an ID of its own.
    let (_, mut restored) = contents_of(&unchanged, &parents).unwrap();
    restored.overlay.count_changes_since_restore(0);
    let save = |disk: &mut TestDisk, number, sectors| {
        disk.grow(sectors);
        let path = disk.save_in(&snapshots, number, Some(3), [None; PAGES]);
        assert_eq!(read(&path).0.disks[0].contents, DiskContents::Changes);
        path
    };
    let grown = save(&mut disk, 4, 2 * SECTORS);
    let other = save(&mut restored, 5, 2 * SECTORS);
    check_exchanged_disk(&grown, &[unchanged, full], &grown, &other);
}

#[test]
fn a_merged_snapshot_keeps_the_identity_of_its_disk() {
    let (_snapshots, paths) = family("merged-identity", 1, 0);
    let (_others, others) = family("other-identity", 11, 0);
    let (newest, parents) = paths.split_last().unwrap();
    let merged = newest.with_extension("merged");
    merge_snapshots(newest, parents, None, &merged, || true).unwrap();
    assert_eq!(read(&merged).1, read(newest).1);
    contents_of(&merged, &[]).unwrap();
    check_exchanged_disk(&merged, &[], &merged, &others[0]);
}

#[test]
fn a_disk_without_an_identity_is_not_verified() {
    let snapshots = Snapshots::new("no-identity");
    let save = |number| {
        let mut disk = TestDisk::on_top(Vec::new());
        disk.write(0, number);
        let path = disk.save_in(&snapshots, number, None, [Some(number); PAGES]);
        // Kiln 1.0 writes no identities.
        let (description, mut state) = read(&path);
        state
            .as_object_mut()
            .unwrap()
            .remove("disk_identities")
            .unwrap();
        let mut file = File::create(path.join(STATE_FILE)).unwrap();
        write_state(&mut file, &description, &state).unwrap();
        path
    };
    let (one, other) = (save(1), save(2));
    fs::copy(other.join(DISK_FILE), one.join(DISK_FILE)).unwrap();
    contents_of(&one, &[]).unwrap();
    let merged = snapshots.path("merged");
    merge_snapshots(&one, &[], None, &merged, || true).unwrap();
    contents_of(&merged, &[]).unwrap();
}
