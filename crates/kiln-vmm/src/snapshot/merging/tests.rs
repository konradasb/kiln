//! Tests with synthetic chains, in which all bytes of a page are equal, and the state describes no
//! real machine. The tests in `tests/linux_guests` restore guests from merged snapshots.

use std::array;
use std::fs;
use std::os::unix::fs::{FileExt, MetadataExt};

use kiln_snapshot::PAGE_SIZE;
use kiln_test_files::TestDirectory;
use serde_json::{Value, json};

use super::*;

mod damage;
mod histories;
mod test_disk;

/// The number of pages of the guest.
const PAGES: usize = 5;

/// A directory with snapshots, which is removed on drop.
struct Snapshots(TestDirectory);

impl Snapshots {
    fn new(name: &str) -> Self {
        Self(TestDirectory::new(name))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Creates a snapshot with this number and these pages. `None` is an unchanged page of an
    /// incremental snapshot.
    fn save<const COUNT: usize>(
        &self,
        number: u8,
        parent: Option<u8>,
        pages: [Option<u8>; COUNT],
    ) -> PathBuf {
        self.save_with_disks(number, parent, pages, Vec::new(), &[])
    }

    /// Creates a snapshot like [`Self::save`], whose description contains these disks, and
    /// whose state contains these identities.
    fn save_with_disks<const COUNT: usize>(
        &self,
        number: u8,
        parent: Option<u8>,
        pages: [Option<u8>; COUNT],
        disks: Vec<SavedDisk>,
        identities: &[DiskIdentity],
    ) -> PathBuf {
        let path = self.path(&number.to_string());
        fs::create_dir(&path).unwrap();
        let memory = File::create(path.join(MEMORY_FILE)).unwrap();
        let memory_bytes = PAGE_SIZE * u64::try_from(COUNT).unwrap();
        memory.set_len(memory_bytes).unwrap();
        let mut changed = PageSet::new(memory_bytes / PAGE_SIZE);
        for (page, value) in (0..).zip(pages) {
            // A page of zeros can be a hole in any snapshot.
            if let Some(value) = value.filter(|value| *value != 0) {
                memory
                    .write_all_at(&[value; 4096], page * PAGE_SIZE)
                    .unwrap();
            }
            if value.is_some() {
                changed.insert(page);
            }
        }
        let changed = changed.to_bytes();
        if parent.is_some() {
            fs::write(path.join(CHANGED_PAGES_FILE), &changed).unwrap();
        }
        let description = Description {
            id: id(number),
            parent: parent.map(id),
            kiln: "1.0.0".to_owned(),
            architecture: "none".to_owned(),
            created: format!("on day {number}"),
            memory_bytes,
            page_bytes: PAGE_SIZE,
            changed_pages_crc32: parent.map(|_| Checksum::of(&changed)),
            disks,
        };
        let mut state = File::create(path.join(STATE_FILE)).unwrap();
        let machine = json!({ "number": number, "disk_identities": identities });
        write_state(&mut state, &description, &machine).unwrap();
        path
    }
}

fn id(number: u8) -> SnapshotId {
    SnapshotId::from_random([number; 16])
}

/// Returns the byte value of each page of a snapshot.
fn pages(snapshot: &Path) -> Vec<u8> {
    let memory = fs::read(snapshot.join(MEMORY_FILE)).unwrap();
    let pages = memory.chunks(4096).map(|page| {
        assert!(page.iter().all(|byte| *byte == page[0]));
        page[0]
    });
    pages.collect()
}

fn read(snapshot: &Path) -> (Description, Value) {
    read_state(File::open(snapshot.join(STATE_FILE)).unwrap()).unwrap()
}

#[test]
fn a_merged_snapshot_contains_the_newest_version_of_each_page() {
    let snapshots = Snapshots::new("pages");
    let full = snapshots.save(1, None, [1, 1, 1, 1, 0].map(Some));
    let first = snapshots.save(2, Some(1), [None, Some(2), Some(2), Some(0), None]);
    let second = snapshots.save(3, Some(2), [None, None, Some(3), None, None]);
    fs::write(second.join(WORKING_SET_FILE), "a hint").unwrap();

    let all = snapshots.path("all");
    let merged =
        merge_snapshots(&second, &[first.clone(), full.clone()], None, &all, || true).unwrap();
    assert_eq!(pages(&all), [1, 2, 3, 0, 0]);
    // The page of zeros is a hole, if the file system has holes of this size.
    let blocks = fs::metadata(all.join(MEMORY_FILE)).unwrap().blocks();
    let limit = if cfg!(target_os = "macos") { 5 } else { 3 };
    assert!(blocks * 512 <= limit * PAGE_SIZE, "{blocks}");
    assert!(!all.join(CHANGED_PAGES_FILE).exists());
    assert_eq!(fs::read(all.join(WORKING_SET_FILE)).unwrap(), b"a hint");
    let (newest, state) = read(&second);
    let expected = Description {
        parent: None,
        changed_pages_crc32: None,
        kiln: env!("CARGO_PKG_VERSION").to_owned(),
        ..newest
    };
    assert_eq!(read(&all), (expected.clone(), state));
    assert_eq!(merged, expected);

    // A merge of the incremental snapshots contains only the changes.
    let changes = snapshots.path("changes");
    merge_snapshots(&second, &[first], Some(id(1)), &changes, || true).unwrap();
    assert_eq!(pages(&changes), [0, 2, 3, 0, 0]);
    let map = fs::read(changes.join(CHANGED_PAGES_FILE)).unwrap();
    assert_eq!(map, [0b0_1110]);
    let (description, _) = read(&changes);
    assert_eq!((description.id, description.parent), (id(3), Some(id(1))));
    assert_eq!(description.changed_pages_crc32, Some(Checksum::of(&map)));

    // A merged snapshot can be merged again.
    let again = snapshots.path("again");
    merge_snapshots(&changes, &[full], None, &again, || true).unwrap();
    assert_eq!(pages(&again), pages(&all));
}

#[test]
fn a_merge_supports_all_combinations_of_changes_holes_and_data() {
    // Each page has one of the combinations, in an order with runs of different lengths.
    const COUNT: usize = 180;
    let combination = |page: usize| (page * page / 7) % 18;
    let version = |number: u8, choice: usize| [None, Some(0), Some(number)][choice % 3];
    let full: [_; COUNT] = array::from_fn(|page| Some(u8::from(combination(page) < 9)));
    let first: [_; COUNT] = array::from_fn(|page| version(2, combination(page)));
    let second: [_; COUNT] = array::from_fn(|page| version(3, combination(page) / 3));
    let expected = (0..COUNT).map(|page| second[page].or(first[page]).or(full[page]).unwrap());

    let snapshots = Snapshots::new("combinations");
    let parents = [
        snapshots.save(1, None, full),
        snapshots.save(2, Some(1), first),
    ];
    let newest = snapshots.save(3, Some(2), second);
    let all = snapshots.path("all");
    merge_snapshots(&newest, &parents, None, &all, || true).unwrap();
    assert_eq!(pages(&all), expected.collect::<Vec<_>>());

    let merged = snapshots.path("changes");
    merge_snapshots(&newest, &parents, Some(id(1)), &merged, || true).unwrap();
    let expected = (0..COUNT).map(|page| second[page].or(first[page]).unwrap_or(0));
    assert_eq!(pages(&merged), expected.collect::<Vec<_>>());
}

#[test]
fn a_snapshot_that_is_truncated_during_a_merge_is_an_error() {
    let snapshots = Snapshots::new("truncated");
    let full = snapshots.save(1, None, [Some(1); PAGES]);
    let memory = File::options().write(true).open(full.join(MEMORY_FILE));
    let memory = memory.unwrap();
    let merged = snapshots.path("merged");
    // The missing data looks like a hole at the end.
    let truncate = || {
        memory.set_len(0).unwrap();
        true
    };
    let error = merge_snapshots(&full, &[], None, &merged, truncate).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotWritten, "{error}");
    assert!(!merged.exists());
}

#[test]
fn a_merge_does_not_interpret_the_state() {
    let snapshots = Snapshots::new("state");
    let full = snapshots.save(1, None, [Some(1); PAGES]);
    let (description, _) = read(&full);
    // A parser would change the order of the fields and the spelling of the number.
    let text = r#"{"b":1.50,"a":[[],[]]}"#;
    let state = RawValue::from_string(text.to_owned()).unwrap();
    let mut file = File::create(full.join(STATE_FILE)).unwrap();
    write_state(&mut file, &description, &state).unwrap();
    let merged = snapshots.path("merged");
    merge_snapshots(&full, &[], None, &merged, || true).unwrap();
    let merged = fs::read_to_string(merged.join(STATE_FILE)).unwrap();
    assert_eq!(merged.lines().nth(1), Some(text));
}

#[test]
fn a_working_set_that_no_restore_can_use_is_not_merged() {
    let snapshots = Snapshots::new("large-hint");
    let full = snapshots.save(1, None, [Some(1); PAGES]);
    let working_set = File::create(full.join(WORKING_SET_FILE)).unwrap();
    working_set.set_len((16 << 20) + 1).unwrap();
    let merged = snapshots.path("merged");
    merge_snapshots(&full, &[], None, &merged, || true).unwrap();
    assert_eq!(pages(&merged), [1; PAGES]);
    assert!(!merged.join(WORKING_SET_FILE).exists());
}

#[test]
fn a_failed_merge_leaves_no_files() {
    let snapshots = Snapshots::new("wrong");
    let full = snapshots.save(1, None, [Some(1); PAGES]);
    let first = snapshots.save(2, Some(1), [Some(2), None, None, None, None]);
    let second = snapshots.save(3, Some(2), [Some(3), None, None, None, None]);
    let all = [full.clone(), first.clone()];
    let merged = snapshots.path("merged");
    for (parents, since, code) in [
        (&all[..1], None, ErrorCode::SnapshotParentMissing),
        (&[], Some(1), ErrorCode::SnapshotParentMissing),
        (&all, Some(3), ErrorCode::ChangesUnknown),
        (&all, Some(9), ErrorCode::ChangesUnknown),
    ] {
        let error = merge_snapshots(&second, parents, since.map(id), &merged, || true).unwrap_err();
        assert_eq!(error.code(), code, "{error}");
        assert!(!merged.exists());
    }

    // An existing directory is not changed.
    let error = merge_snapshots(&second, &all, None, &full, || true).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotWritten, "{error}");
    assert_eq!(pages(&full), [1; PAGES]);

    // A damaged file is detected before the first write.
    fs::write(first.join(CHANGED_PAGES_FILE), [0b1_1111]).unwrap();
    let error = merge_snapshots(&second, &all, None, &merged, || true).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotDamaged, "{error}");
    assert!(!merged.exists());
}
