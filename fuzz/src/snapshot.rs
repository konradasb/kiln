//! The files of an untrusted snapshot.

mod stream;

use std::collections::BTreeSet;
use std::env::consts::ARCH;
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use arbitrary::{Arbitrary, Unstructured};
#[cfg(target_arch = "aarch64")]
use kiln_devices::PowerButtonState;
use kiln_devices::SerialState;
#[cfg(target_arch = "aarch64")]
use kiln_hypervisor::counter_frequency;
#[cfg(target_arch = "x86_64")]
use kiln_interrupts::IoApicState;
use kiln_snapshot::format::{NEWEST, OLDEST};
use kiln_snapshot::{
    CHANGED_PAGES_FILE, Checksum, Description, DiskContents, MEMORY_FILE, PAGE_SIZE, PageSet,
    ReadError, STATE_FILE, SavedDisk, SnapshotId, WorkingSet, read_description, read_state,
    write_state,
};
use kiln_spec::{MemoryLoad, SavedClock, SavedMemory};
use kiln_test_files::TestDirectory;
use kiln_vmm::{MachineState, RestoreError, SavedVm};
use serde_json::{Value, json};

use stream::{Records, check_stream};

/// The number of guest pages.
const PAGE_COUNT: u64 = 16;

/// The disk of the guest.
const DISK: &str = "disk0";

/// The maximum number of snapshots in a chain.
const MAX_SNAPSHOTS: usize = 6;

/// The input of a parser.
#[derive(Arbitrary, Debug)]
enum Input<'data> {
    /// Arbitrary bytes in place of the state file.
    StateFile(&'data [u8]),
    /// An arbitrary state after a valid first line. A fuzzer cannot guess checksums.
    State {
        /// The format version.
        #[arbitrary(with = supported_format)]
        format: u32,
        /// The state.
        state: &'data [u8],
    },
    /// An arbitrary page map, for a guest with this many pages.
    ChangedPages(u16, &'data [u8]),
    /// A chain of snapshots.
    Chain(Chain),
    /// Arbitrary bytes in place of the working set file.
    WorkingSet(&'data [u8]),
    /// An arbitrary snapshot stream.
    Stream(&'data [u8]),
    /// A stream of valid records, which can contradict each other.
    Records(Records<'data>),
    /// The ranges of read and written pages in a working set file, as first pages and counts.
    PageRanges([Vec<(u8, u8)>; 2]),
}

/// Snapshots, one of which is restored.
#[derive(Arbitrary, Debug)]
struct Chain {
    /// The snapshots.
    snapshots: Vec<Snapshot>,
    /// The index of the restored snapshot.
    wanted: u8,
    /// The snapshots that are specified as parents, as a bitmap.
    parents: u8,
    /// Whether the memory is restored lazily. The guest never accesses it.
    is_lazy: bool,
}

/// A valid or almost valid snapshot.
#[derive(Arbitrary, Clone, Copy, Debug)]
struct Snapshot {
    /// The format version of the state file.
    #[arbitrary(with = supported_format)]
    format: u32,
    /// The parent, which can be a later snapshot or missing.
    parent: Option<u8>,
    /// The pages of an incremental snapshot.
    pages: u16,
    /// The content of the disk, if included. A full snapshot has all blocks or none.
    disk: Option<Disk>,
    /// The defect.
    flaw: Option<Flaw>,
}

/// The disk content of a snapshot.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Disk {
    /// All blocks.
    Full,
    /// The changed blocks.
    Changes,
    /// No blocks, because none changed.
    Unchanged,
}

/// The defect of a snapshot.
#[derive(Arbitrary, Clone, Copy, Debug, Eq, PartialEq)]
enum Flaw {
    /// The state file is truncated to this length.
    StateCutOff(u16),
    /// The memory file is missing.
    NoMemory,
    /// The memory file is one byte too long.
    LongMemory,
    /// The guest has twice as much memory.
    OtherGuest,
    /// The page map is missing.
    NoMap,
    /// One bit of the page map is inverted.
    ChangedMap(u8),
    /// The page map is for a guest with more memory, and has a valid checksum.
    LongMap,
    /// The page size is different.
    OtherPages,
}

/// Parses arbitrary files of a snapshot, and restores from chains of snapshots. Kiln must refuse
/// every invalid snapshot.
pub fn snapshot(data: &[u8]) {
    match crate::input(data) {
        Some(Input::StateFile(file)) => check_state_file(file),
        Some(Input::State { format, state }) => check_state(format, state),
        Some(Input::ChangedPages(page_count, map)) => check_map(map, page_count.into()),
        Some(Input::Chain(chain)) => chain.check(),
        Some(Input::WorkingSet(file)) => check_working_set(file),
        Some(Input::PageRanges(ranges)) => check_working_set(&working_set_file(&ranges)),
        Some(Input::Stream(stream)) => _ = check_stream(stream),
        Some(Input::Records(records)) => _ = check_stream(&records.to_stream()),
        None => {}
    }
}

/// Parses arbitrary bytes as a state file.
fn check_state_file(file: &[u8]) {
    let description = read_description(file);
    if let Ok((read, _)) = read_state::<Value>(file) {
        assert_eq!(read, description.unwrap());
    }
}

/// Chooses a format version that Kiln can read.
fn supported_format(input: &mut Unstructured<'_>) -> arbitrary::Result<u32> {
    input.int_in_range(OLDEST..=NEWEST)
}

/// Returns a state file with valid checksums. Kiln itself writes only the newest format.
fn state_file(format: u32, description: &Description, state: &[u8]) -> Vec<u8> {
    let mut header = serde_json::to_value(description).unwrap();
    header["kiln_snapshot"] = format.into();
    header["state_bytes"] = state.len().into();
    header["state_crc32"] = serde_json::to_value(Checksum::of(state)).unwrap();
    let mut header = header.to_string();
    if format >= 4 {
        // The checksum is the last field, and includes everything before it.
        header.pop();
        let checksum = Checksum::of(header.as_bytes());
        header = format!(r#"{header},"description_crc32":"{checksum}"}}"#);
    }
    [header.as_bytes(), b"\n", state, b"\n"].concat()
}

/// Parses an arbitrary machine state. A valid one is unchanged after serialization and parsing.
fn check_state(format: u32, state: &[u8]) {
    let file = state_file(format, &description(0), state);
    let value = read_state::<Value>(&file[..]).map(|(_, value)| value);
    if let Err(error) = &value {
        // The format and the checksums are valid.
        assert!(matches!(error, ReadError::InvalidState(_)), "{error}");
    }
    // A state in an older format is converted.
    if format == NEWEST {
        assert_eq!(value.ok(), serde_json::from_slice::<Value>(state).ok());
    }
    if let Ok((description, state)) = read_state::<MachineState>(&file[..]) {
        let mut file = Vec::new();
        write_state(&mut file, &description, &state).unwrap();
        assert_eq!(read_state(&file[..]).unwrap(), (description, state));
    }
}

/// Returns the snapshot of all working sets.
fn snapshot_id() -> SnapshotId {
    SnapshotId::from_random([0; 16])
}

/// Returns a working set file with these ranges of pages, which can be invalid.
fn working_set_file([read, written]: &[Vec<(u8, u8)>; 2]) -> Vec<u8> {
    let document = json!({
        "kiln_working_set": 1,
        "snapshot": snapshot_id(),
        "page_bytes": PAGE_SIZE,
        "read": read,
        "written": written,
    });
    document.to_string().into_bytes()
}

/// Parses an arbitrary working set. Its pages are in guest memory, and it is unchanged after
/// serialization and parsing.
fn check_working_set(file: &[u8]) {
    let id = snapshot_id();
    let Ok(set) = WorkingSet::read(file, id, PAGE_COUNT) else {
        return;
    };
    let mut pages = set.read.iter().chain(&set.written);
    assert!(pages.all(|range| !range.is_empty() && range.end <= PAGE_COUNT));
    let mut file = Vec::new();
    set.write(&mut file).unwrap();
    assert_eq!(WorkingSet::read(&file[..], id, PAGE_COUNT).unwrap(), set);
}

/// Parses an arbitrary page map for a guest with this many pages.
fn check_map(map: &[u8], page_count: u64) {
    let Ok(set) = PageSet::from_bytes(map, page_count) else {
        return;
    };
    assert_eq!(set.to_bytes(), map);
    let mut next = 0;
    for range in set.ranges() {
        assert!(next <= range.start && range.start < range.end);
        assert!((next..range.start).all(|page| !set.contains(page)));
        assert!(range.clone().all(|page| set.contains(page)));
        next = range.end;
    }
    assert!(next <= page_count);
    assert!((next..page_count).all(|page| !set.contains(page)));
}

/// Returns the header of the snapshot with this index, if the snapshot is full.
fn description(number: u8) -> Description {
    Description {
        id: SnapshotId::from_random([number; 16]),
        parent: None,
        kiln: "0.2.0".to_owned(),
        architecture: ARCH.to_owned(),
        created: "2026-12-22T09:00:00.000Z".to_owned(),
        memory_bytes: PAGE_COUNT * PAGE_SIZE,
        page_bytes: PAGE_SIZE,
        changed_pages_crc32: None,
        disks: Vec::new(),
    }
}

impl Chain {
    /// Restores from the snapshot, which must fail with the correct error.
    fn check(mut self) {
        self.snapshots.truncate(MAX_SNAPSHOTS);
        if self.snapshots.is_empty() {
            return;
        }
        let directory = TestDirectory::new("fuzz");
        for (number, snapshot) in (0..).zip(&self.snapshots) {
            let disk = self.contents_of_disk(number);
            snapshot.write(number, self.parent(number), disk, &path(&directory, number));
        }
        let wanted = self.number(self.wanted);
        let saved = match SavedVm::open(&path(&directory, wanted)) {
            Ok(saved) => saved,
            Err(error) => {
                assert!(self.snapshots[usize::from(wanted)].is_cut_off(), "{error}");
                return;
            }
        };
        let memory = SavedMemory {
            load: if self.is_lazy {
                MemoryLoad::Lazy
            } else {
                MemoryLoad::Eager
            },
            ..Default::default()
        };
        // The state has no vCPU, which Kiln detects only after it has created the memory. The test
        // therefore requires no hypervisor, and the error shows how far the restore got.
        let parents = self.given_parents();
        let saved = saved.with_parents(parents.map(|number| path(&directory, number)).collect());
        let error = saved.restore(&memory, SavedClock::CatchUp, None).err();
        let error = error.unwrap();
        assert_ne!(error.to_string(), "");
        let has_memory = matches!(error, RestoreError::Machine(_));
        if let Some(is_whole) = self.is_whole() {
            assert_eq!(has_memory, is_whole && self.has_whole_disk(), "{error}");
        }
    }

    /// Returns the index of an existing snapshot.
    fn number(&self, number: u8) -> u8 {
        number % self.count()
    }

    /// Returns the number of snapshots.
    fn count(&self) -> u8 {
        self.snapshots.len().try_into().unwrap()
    }

    /// Returns the indices of the specified parents.
    fn given_parents(&self) -> impl Iterator<Item = u8> {
        (0..self.count()).filter(|number| self.parents >> number & 1 == 1)
    }

    /// Returns the index of the parent of a snapshot. One index belongs to no snapshot. No snapshot
    /// is its own parent.
    fn parent(&self, number: u8) -> Option<u8> {
        let parent = self.snapshots[usize::from(number)].parent;
        let parent = parent.map(|parent| parent % (self.count() + 1));
        parent.filter(|parent| *parent != number)
    }

    /// Returns the disk content of a snapshot.
    fn contents_of_disk(&self, number: u8) -> Option<DiskContents> {
        let disk = self.snapshots[usize::from(number)].disk?;
        Some(match disk {
            _ if self.parent(number).is_none() => DiskContents::Full,
            Disk::Full => DiskContents::Full,
            Disk::Changes => DiskContents::Changes,
            Disk::Unchanged => DiskContents::Unchanged,
        })
    }

    /// Returns whether the chain contains the complete disk, if the restored snapshot includes it.
    /// The memory must be complete, so all snapshots of the chain exist.
    fn has_whole_disk(&self) -> bool {
        let mut number = self.number(self.wanted);
        if self.contents_of_disk(number).is_none() {
            return true;
        }
        loop {
            match self.contents_of_disk(number) {
                None => return false,
                Some(DiskContents::Full) => return true,
                Some(DiskContents::Changes | DiskContents::Unchanged) => {}
            }
            let Some(parent) = self.parent(number) else {
                return false;
            };
            number = parent;
        }
    }

    /// Returns whether the chain contains every page of the restored snapshot, or `None` if this is
    /// unknown: a truncated parent can still have a valid header.
    fn is_whole(&self) -> Option<bool> {
        let mut parents: BTreeSet<_> = self.given_parents().collect();
        if parents
            .iter()
            .any(|parent| self.snapshots[usize::from(*parent)].is_cut_off())
        {
            return None;
        }
        let mut number = self.number(self.wanted);
        loop {
            let snapshot = self.snapshots[usize::from(number)];
            let parent = self.parent(number);
            let is_right = match snapshot.flaw {
                None | Some(Flaw::StateCutOff(_)) => true,
                Some(Flaw::NoMemory | Flaw::LongMemory | Flaw::OtherGuest) => false,
                // A full snapshot has no page map.
                Some(Flaw::NoMap | Flaw::ChangedMap(_) | Flaw::LongMap | Flaw::OtherPages) => {
                    parent.is_none()
                }
            };
            if !is_right {
                return Some(false);
            }
            let Some(parent) = parent else {
                return Some(true);
            };
            if !parents.remove(&parent) {
                return Some(false);
            }
            number = parent;
        }
    }
}

impl Snapshot {
    /// Returns whether the state file is truncated.
    fn is_cut_off(self) -> bool {
        matches!(self.flaw, Some(Flaw::StateCutOff(_)))
    }

    /// Writes the files of the snapshot.
    fn write(self, number: u8, parent: Option<u8>, disk: Option<DiskContents>, directory: &Path) {
        fs::create_dir(directory).unwrap();
        let mut description = description(number);
        let disks = disk.map(|contents| SavedDisk {
            id: DISK.to_owned(),
            contents,
        });
        description.disks = disks.into_iter().collect();
        match self.flaw {
            Some(Flaw::OtherGuest) => description.memory_bytes *= 2,
            Some(Flaw::OtherPages) => description.page_bytes *= 2,
            _ => {}
        }
        if let Some(parent) = parent {
            let mut map = self.pages.to_le_bytes().to_vec();
            map.resize(
                PageSet::file_size(description.page_count())
                    .try_into()
                    .unwrap(),
                0,
            );
            if self.flaw == Some(Flaw::LongMap) {
                map.push(0);
            }
            description.parent = Some(SnapshotId::from_random([parent; 16]));
            description.changed_pages_crc32 = Some(Checksum::of(&map));
            if let Some(Flaw::ChangedMap(bit)) = self.flaw {
                let byte = usize::from(bit / 8) % map.len();
                map[byte] ^= 1 << (bit % 8);
            }
            if self.flaw != Some(Flaw::NoMap) {
                fs::write(directory.join(CHANGED_PAGES_FILE), map).unwrap();
            }
        }
        if self.flaw != Some(Flaw::NoMemory) {
            let memory = File::create(directory.join(MEMORY_FILE)).unwrap();
            let is_long = self.flaw == Some(Flaw::LongMemory);
            memory
                .set_len(description.memory_bytes + u64::from(is_long))
                .unwrap();
            memory.write_all_at(&[number], 0).unwrap();
        }
        let state = state_without_vcpus().to_string();
        let mut state = state_file(self.format, &description, state.as_bytes());
        if let Some(Flaw::StateCutOff(size)) = self.flaw {
            // At least the end of the last line is missing.
            state.truncate(usize::from(size) % state.len());
        }
        fs::write(directory.join(STATE_FILE), state).unwrap();
    }
}

/// Returns the directory of a snapshot.
fn path(directory: &TestDirectory, number: u8) -> PathBuf {
    directory.join(number.to_string())
}

/// Returns a machine state that no spec permits.
fn state_without_vcpus() -> Value {
    let mut state = json!({
        "spec": {
            "boot": { "kernel": "/kernel" },
            "memory": { "size": format!("{}KiB", PAGE_COUNT * PAGE_SIZE / 1024) },
            "disks": [{ "id": DISK, "path": "/disk", "overlay": "/overlay" }],
        },
        "vcpus": [],
        "board": { "serial": SerialState::default(), "virtio": [] },
    });
    set_architecture_state(&mut state);
    state
}

/// Adds the parts of the state that depend on the architecture.
#[cfg(target_arch = "x86_64")]
fn set_architecture_state(state: &mut Value) {
    state["clocks"] = json!({ "guest_ns": 0, "wall_ns": 0, "tsc_khz": 1, "vcpus": [] });
    state["board"]["io_apic"] = json!(IoApicState::default());
}

/// Adds the parts of the state that depend on the architecture.
#[cfg(target_arch = "aarch64")]
fn set_architecture_state(state: &mut Value) {
    state["clocks"] = json!({ "wall_ns": 0, "counter_hz": counter_frequency(), "vcpus": [] });
    state["board"]["power_button"] = json!(PowerButtonState::default());
    state["board"]["interrupt_controller"] = Value::Null;
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn the_generated_working_sets_are_valid() {
        let file = working_set_file(&[vec![(0, 2), (4, 1)], vec![(15, 1)]]);
        let set = WorkingSet::read(&file[..], snapshot_id(), PAGE_COUNT).unwrap();
        assert_eq!(set.page_counts(), [3, 1]);
    }

    #[test]
    fn the_state_of_the_chains_is_valid_in_all_formats() {
        let state = state_without_vcpus();
        for format in OLDEST..=NEWEST {
            let file = state_file(format, &description(0), state.to_string().as_bytes());
            assert_eq!(read_state::<Value>(&file[..]).unwrap().1, state);
            read_state::<MachineState>(&file[..]).unwrap();
            check_state(format, state.to_string().as_bytes());
            check_state(format, b"{");
        }
    }
}
