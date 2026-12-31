//! Snapshots of earlier releases, which this version must be able to restore.
//!
//! The stored files are in `tests/snapshots`, whose README describes how to create them. The guest
//! memory is not stored, because it is large and has no version-dependent format. Only the pages
//! with the virtqueues are stored, because the devices read them immediately. The VMs in these
//! tests therefore never run.

use std::arch::x86_64::__cpuid;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::ops::{Range, RangeInclusive};
use std::os::unix::fs::FileExt;
use std::path::Path;

use kiln_lab_files::lab_directory;

use kiln_snapshot::{
    CHANGED_PAGES_FILE, Description, MEMORY_FILE, STATE_FILE, SavedDisk, SnapshotId,
    WORKING_SET_FILE, WorkingSet, read_state,
};
use kiln_spec::{DiskSpec, MemoryLoad, NetworkSpec, SavedClock, SpecOverrides};
use kiln_vmm::{Action, MachineError, MachineState, RestoreError, SavedVm};
use serde_json::{Value, json};

use crate::network_namespace;
use crate::overlays::{empty_disk, start};
use crate::restore::{assert_same, comparable};
use crate::saved_disks::{DISK, change, save, temporary};
use crate::scratch_file::ScratchFile;
use crate::snapshots::Directory;

/// The snapshots of a chain, each in a directory with this name.
const CHAIN: [&str; 2] = ["full", "incremental"];

/// The file with the consecutive pages of the virtqueues at the end of the chain.
const QUEUES_FILE: &str = "queues";

/// The size of a page.
const PAGE: usize = 4096;

/// The size of the root disk of the guest, which must not change.
const ROOT_BYTES: u64 = 64 << 20;

/// The files of a release.
struct Release {
    /// The version, which is the name of the directory.
    version: &'static str,
    /// The files, by their relative path.
    files: &'static [(&'static str, &'static [u8])],
}

/// Embeds the files of releases in this program, because the lab host does not have the repository.
macro_rules! releases {
    ($($version:literal: $files:tt,)*) => {
        &[$(Release { version: $version, files: releases!(@files $version $files) }),*]
    };
    (@files $version:literal [$($file:literal),* $(,)?]) => {
        &[$(($file, include_bytes!(concat!("../snapshots/", $version, "/", $file)))),*]
    };
}

/// All releases whose snapshots this version can read.
const RELEASES: &[Release] = releases! {
    "0.2": [
        "full/state",
        "full/disk-disk1",
        "full/working-set",
        "incremental/state",
        "incremental/disk-disk1",
        "incremental/changed-pages",
        "queues",
    ],
    "0.3": [
        "full/state",
        "full/disk-disk1",
        "full/working-set",
        "incremental/state",
        "incremental/disk-disk1",
        "incremental/changed-pages",
        "queues",
    ],
    "1.0": [
        "full/state",
        "full/disk-disk1",
        "full/working-set",
        "incremental/state",
        "incremental/disk-disk1",
        "incremental/changed-pages",
        "queues",
    ],
};

impl Release {
    /// Writes the files to a directory with this name.
    fn unpack(&self, name: &str) -> Directory {
        let directory = Directory::new(name);
        for name in CHAIN {
            fs::create_dir(directory.0.join(name)).unwrap();
        }
        for (path, content) in self.files {
            fs::write(directory.0.join(path), content).unwrap();
        }
        directory
    }
}

/// Returns a synthetic working set, which is always the same.
fn working_set(snapshot: SnapshotId) -> WorkingSet {
    WorkingSet {
        snapshot,
        read: vec![1..2, 300..400],
        written: std::iter::once(7..9).collect(),
    }
}

/// Creates a chain of snapshots without the memory, from a VM with one device of each type.
fn make(directory: &Path) {
    network_namespace::enter_with_tap("tap0", "10.9.0.1/24");
    let (base, own) = (empty_disk("release-base"), empty_disk("release-own"));
    let scratch = Directory::new("release-vm");
    let socket = scratch.0.join("socket");
    let mut spec = temporary(base.path(), &scratch.0, &socket);
    let root = fs::metadata(&spec.disks[0].path).unwrap();
    assert_eq!(root.len(), ROOT_BYTES);
    spec.cpu.count = 2;
    spec.disks.push(DiskSpec::new(own.path()));
    spec.networks.push(NetworkSpec {
        tap: Some("tap0".to_owned()),
        ..NetworkSpec::default()
    });
    let mut vm = start(spec);
    let mut parent = None;
    for name in CHAIN {
        change(&socket, &format!("{name:.7}"));
        if parent.is_some() {
            vm.act(Action::Pause).unwrap();
        }
        let (snapshot, id, _) = save(&mut vm, &format!("release-{name}"), parent);
        let kept = directory.join(name);
        fs::create_dir_all(&kept).unwrap();
        let disk = SavedDisk::file_name(DISK);
        for file in [STATE_FILE, &disk, CHANGED_PAGES_FILE] {
            if file != CHANGED_PAGES_FILE || parent.is_some() {
                fs::copy(snapshot.0.join(file), kept.join(file)).unwrap();
            }
        }
        if parent.is_none() {
            let mut file = File::create(kept.join(WORKING_SET_FILE)).unwrap();
            working_set(id).write(&mut file).unwrap();
        }
        parent = Some(id);
    }
    // The VM is still paused, and this snapshot contains all of the memory.
    let (all, ..) = save(&mut vm, "release-all", None);
    let memory = File::open(all.0.join(MEMORY_FILE)).unwrap();
    let mut pages = Vec::new();
    for address in queue_pages(&state(&all.0).1) {
        let mut page = [0; PAGE];
        memory.read_exact_at(&mut page, address).unwrap();
        pages.extend(page);
    }
    fs::write(directory.join(QUEUES_FILE), pages).unwrap();
}

/// Returns the addresses of the pages with virtqueues in a state.
fn queue_pages(state: &Value) -> BTreeSet<u64> {
    let page = u64::try_from(PAGE).unwrap();
    let mut pages = BTreeSet::new();
    for device in state["board"]["virtio"].as_array().unwrap() {
        let registers = &device["transport"]["front_end"]["registers"];
        for queue in registers["queues"].as_array().unwrap() {
            if queue["is_enabled"] != true {
                continue;
            }
            let number = |name: &str| queue["layout"][name].as_u64().unwrap();
            // The size of each part, from virtio 1.3, section 2.7.
            for (part, entry, rest) in [("descriptors", 16, 0), ("available", 2, 6), ("used", 8, 6)]
            {
                let start = number(part);
                let end = start + number("size") * entry + rest;
                pages.extend((start / page..end.div_ceil(page)).map(|number| number * page));
            }
        }
    }
    pages
}

/// Returns the description and the state in a snapshot, in the format of this version.
pub(crate) fn state(directory: &Path) -> (Description, Value) {
    let file = File::open(directory.join(STATE_FILE)).unwrap();
    let (description, state) = read_state::<MachineState>(file).unwrap();
    (description, serde_json::to_value(state).unwrap())
}

/// Returns the part of a state that a restore without a resumption does not change.
fn unchanged_part(state: Value) -> Value {
    /// The pending interrupts (IRR) in the local APIC, as hexadecimal digits.
    const REQUESTS: Range<usize> = 0x200 * 2..0x280 * 2;
    /// The position in the event queue of the vsock device, which is after three disks and a
    /// network card.
    const VSOCK_EVENTS: &str = "/board/virtio/4/transport/front_end/registers/queues/2/position";
    /// The MSR `IA32_PERF_CAPABILITIES`.
    const COUNTER_CAPABILITIES: u32 = 0x345;
    /// The number of disks. They are the first virtio devices.
    const DISK_COUNT: usize = 3;
    /// The limits of discard and write-zeroes in the registers of a disk, as hexadecimal digits.
    const CLEARING_LIMITS: Range<usize> = 36 * 2..60 * 2;
    let mut state = comparable(state);
    for vcpu in state["vcpus"].as_array_mut().unwrap() {
        // A restored device raises an interrupt for each queue, in case the last one was lost.
        let mut local_apic = vcpu["state"]["local_apic"].as_str().unwrap().to_owned();
        local_apic.replace_range(REQUESTS, &"0".repeat(REQUESTS.len()));
        vcpu["state"]["local_apic"] = local_apic.into();
        // Format 1 contains this MSR, although it was not visible to the guest.
        let registers = vcpu["state"]["model"].as_array_mut().unwrap().iter_mut();
        for register in registers.filter(|register| register["index"] == COUNTER_CAPABILITIES) {
            register["value"] = 0.into();
        }
    }
    // The disks of formats 1 and 2 have no discard, so their guests do not read its limits.
    let devices = state["board"]["virtio"].as_array_mut().unwrap();
    for disk in &mut devices[..DISK_COUNT] {
        let mut registers = disk["transport"]["device_registers"]
            .as_str()
            .unwrap()
            .to_owned();
        registers.replace_range(CLEARING_LIMITS, &"0".repeat(CLEARING_LIMITS.len()));
        disk["transport"]["device_registers"] = registers.into();
    }
    // The vsock device reports the reset of its connections to the guest.
    *state.pointer_mut(VSOCK_EVENTS).unwrap() = Value::Null;
    state
}

/// Removes the memory type registers (MTRRs) of a restored guest, which releases up to 1.0 did not
/// save. Checks that they have the values of a new guest.
fn remove_unsaved_memory_types(after: &mut Value, before: &Value) {
    /// The MSRs with numbers in this range are the MTRRs, except for `IA32_PAT`, which all releases
    /// have saved.
    const MEMORY_TYPES: RangeInclusive<u64> = 0x200..=0x2ff;
    /// `IA32_MTRR_DEF_TYPE`, with its value for enabled MTRRs and write-back memory.
    const DEFAULT_TYPE: (u64, u64) = (0x2ff, 0x806);
    let vcpus = before["vcpus"].as_array().unwrap();
    for (vcpu, before) in after["vcpus"].as_array_mut().unwrap().iter_mut().zip(vcpus) {
        let saved = before["state"]["model"].as_array().unwrap();
        let was_saved = |index: u64| saved.iter().any(|register| register["index"] == index);
        let registers = vcpu["state"]["model"].as_array_mut().unwrap();
        let added = registers.extract_if(.., |register| {
            let index = register["index"].as_u64().unwrap();
            MEMORY_TYPES.contains(&index) && !was_saved(index)
        });
        let number = |register: &Value, name| register[name].as_u64().unwrap();
        let added = added.map(|register| (number(&register, "index"), number(&register, "value")));
        let set: Vec<_> = added.filter(|(_, value)| *value != 0).collect();
        // A snapshot of this version contains all of them.
        let expected = (!was_saved(DEFAULT_TYPE.0)).then_some(DEFAULT_TYPE);
        assert_eq!(set, Vec::from_iter(expected));
    }
}

/// Returns whether a snapshot is from a host with the same CPU model.
fn is_from_same_cpu_model(snapshot: &Path) -> bool {
    let (_, state) = state(snapshot);
    let answers = state["vcpus"][0]["cpuid"].as_array().unwrap();
    let mut models = answers.iter().filter(|answer| answer["function"] == 1);
    models.next().unwrap()["eax"] == __cpuid(1).eax
}

/// Restores a chain of snapshots without their memory, and checks that the state is complete.
/// `name` is the prefix of all other files.
fn check(chain: &Path, name: &str) {
    let [full, incremental] = CHAIN.map(|name| chain.join(name));
    let queues = fs::read(chain.join(QUEUES_FILE)).unwrap();
    let addresses = queue_pages(&state(&incremental).1);
    assert_eq!(queues.len(), addresses.len() * PAGE);
    let (description, _) = state(&full);
    for snapshot in [&full, &incremental] {
        let memory = File::create(snapshot.join(MEMORY_FILE)).unwrap();
        memory.set_len(description.memory_bytes).unwrap();
        // The memory starts at address 0, and has no gap at these addresses.
        for (page, address) in queues.chunks(PAGE).zip(&addresses) {
            memory.write_all_at(page, *address).unwrap();
        }
    }
    let set = File::open(full.join(WORKING_SET_FILE)).unwrap();
    let set = WorkingSet::read(set, description.id, description.page_count()).unwrap();
    assert_eq!(set, working_set(description.id));

    let own = ["root", "base", "own"].map(|disk| empty_disk(&format!("{name}-{disk}")));
    let root = File::options().write(true).open(own[0].path()).unwrap();
    root.set_len(ROOT_BYTES).unwrap();
    let socket = ScratchFile::new(&format!("{name}-socket"));
    let overrides = json!({
        "disks": {
            "disk0": { "path": own[0].path() },
            DISK: { "path": own[1].path(), "temporary_overlay": chain },
            "disk2": { "path": own[2].path() },
        },
        "vsock": { "socket": socket.path() },
    });
    let mut saved = SavedVm::open(&incremental)
        .unwrap()
        .with_parents(vec![full]);
    let overrides = SpecOverrides::from_value(overrides).unwrap();
    saved.override_spec(&overrides).unwrap();
    let restored = saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None);
    let mut vm = match restored {
        Err(RestoreError::Machine(MachineError::UnfitProcessor(reason)))
            if !is_from_same_cpu_model(&incremental) =>
        {
            println!("not restored on this host: {reason}");
            return;
        }
        restored => restored.unwrap(),
    };

    let (again, ..) = save(&mut vm, &format!("{name}-again"), None);
    let [before, mut after] = [&incremental, &again.0].map(|path| unchanged_part(state(path).1));
    remove_unsaved_memory_types(&mut after, &before);
    for part in ["vcpus", "board"] {
        assert_same(part, &after[part], &before[part]);
    }
    let disk = fs::read(again.0.join(SavedDisk::file_name(DISK))).unwrap();
    // An overlay also contains its metadata.
    let has = |text: &str| {
        disk.chunks(512)
            .any(|sector| sector.starts_with(text.as_bytes()))
    };
    assert!(has("increme") && !has("full"));
    vm.kill();
}

#[test]
fn the_snapshots_of_all_releases_are_read() {
    for release in RELEASES {
        let directory = release.unpack(&format!("read-{}", release.version));
        for name in CHAIN {
            SavedVm::open(&directory.0.join(name)).unwrap();
        }
    }
    // The lab host does not have the repository.
    let kept = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots");
    if let Ok(entries) = fs::read_dir(kept) {
        let entries = entries.map(|entry| entry.unwrap().path());
        assert_eq!(entries.filter(|path| path.is_dir()).count(), RELEASES.len());
    }
}

#[test]
#[ignore = "needs a lab host"]
fn vms_of_all_releases_are_restored() {
    network_namespace::enter_with_tap("tap0", "10.9.0.1/24");
    for release in RELEASES {
        println!("{}", release.version);
        let name = format!("released-{}", release.version);
        check(&release.unpack(&name).0, &name);
    }
}

/// Writes the files to the directory of the logs, which `cargo xtask test` copies from the lab
/// host.
#[test]
#[ignore = "needs a lab host"]
fn snapshots_of_this_version_can_be_stored() {
    let kept = lab_directory().join("test-logs/snapshot-of-this-version");
    let _ = fs::remove_dir_all(&kept);
    make(&kept);
    let copy = Directory::new("release-copy");
    fs::copy(kept.join(QUEUES_FILE), copy.0.join(QUEUES_FILE)).unwrap();
    for name in CHAIN {
        fs::create_dir(copy.0.join(name)).unwrap();
        for file in fs::read_dir(kept.join(name)).unwrap() {
            let file = file.unwrap();
            fs::copy(file.path(), copy.0.join(name).join(file.file_name())).unwrap();
        }
    }
    check(&copy.0, "release-restored");
}
