//! Snapshots of guests that write to their memory during the copy.

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_snapshot::SnapshotId;
use kiln_spec::{MemoryLoad, SavedClock, SerialOutput};
use kiln_units::ByteSize;
use kiln_vmm::{Action, SavedVm, Vm, VmState};
use serde_json::json;

use crate::machine::spec_with_root;
use crate::overlays::start;
use crate::panic_snapshots::SmallFileSystem;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, outcome};

/// Replaces one of eight files of 1 MiB in each round, and then verifies the checksum of the oldest
/// one. An outdated page in a snapshot invalidates a file, or crashes the guest.
const REPLACE_AND_CHECK: &str = "busybox mount -t tmpfs none /tmp; cd /tmp; i=0; while true; do \
    f=$((i % 8)); busybox yes $i | busybox head -c 1048576 >f$f; busybox md5sum f$f >s$f; \
    o=$(((i + 1) % 8)); if [ $i -gt 8 ]; then \
    busybox md5sum -c s$o >/dev/null 2>&1 && echo GOOD || echo WRONG; fi; i=$((i + 1)); done";

/// Returns the number of verified files, all of which must be valid.
fn good_count(output: &Path) -> usize {
    let output = fs::read_to_string(output).unwrap_or_default();
    // The kernel prints the script, which contains both words.
    let mut lines = output.lines().map(str::trim_end);
    let count = lines.clone().filter(|line| *line == "GOOD").count();
    assert!(!lines.any(|line| line == "WRONG"), "{output}");
    count
}

/// Waits until the guest has verified this number of additional files.
fn wait_for_checks(vm: &mut Vm, output: &Path, count: usize) {
    let wanted = good_count(output) + count;
    let deadline = Instant::now() + Duration::from_secs(60);
    while good_count(output) < wanted {
        vm.take_events();
        assert_eq!(vm.state(), VmState::Running, "{:?}", vm.stop_cause());
        assert!(Instant::now() < deadline, "the guest does not go on");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Restores a snapshot, and verifies all files.
fn check(saved: &Directory, parents: &[&Directory]) {
    // Each test has its own directories, but all tests call this function at the same time.
    let name = saved.0.file_name().unwrap().to_string_lossy();
    let parent = saved
        .0
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy();
    let output = ScratchFile::new(&format!("restored-{parent}-{name}"));
    let parents = parents.iter().map(|parent| parent.0.clone()).collect();
    let mut saved = SavedVm::open(&saved.0).unwrap().with_parents(parents);
    let overrides = json!({ "serial": { "path": output.path() } });
    let overrides = kiln_spec::SpecOverrides::from_value(overrides).unwrap();
    saved.override_spec(&overrides).unwrap();
    let restored = saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None);
    let mut vm = restored.unwrap();
    vm.act(Action::Resume).unwrap();
    wait_for_checks(&mut vm, output.path(), 9);
    vm.kill();
}

#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_contains_the_latest_version_of_each_page() {
    for track_changes in [false, true] {
        let output = ScratchFile::new("live-copy");
        let mut spec = spec_with_root();
        spec.memory.size = ByteSize::from_mib(128);
        spec.memory.track_changes = track_changes;
        spec.serial.output = SerialOutput::File;
        spec.serial.path = Some(output.path().to_owned());
        spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{REPLACE_AND_CHECK}\""));
        let mut vm = start(spec);
        wait_for_checks(&mut vm, output.path(), 1);

        let mut parent: Option<SnapshotId> = None;
        let mut chain: Vec<Directory> = Vec::new();
        for number in 0..3 {
            let directory = Directory::new(&format!("live-copy-{track_changes}-{number}"));
            let files = match parent {
                Some(parent) => directory.incremental_files(parent),
                None => directory.files(),
            };
            vm.save(files).unwrap();
            assert_eq!(vm.state(), VmState::Running);
            if number == 1 {
                // The next snapshot also contains the pages that this one has copied.
                thread::sleep(Duration::from_millis(10));
                vm.cancel_snapshot();
                assert_eq!(vm.state(), VmState::Running);
                wait_for_checks(&mut vm, output.path(), 1);
                continue;
            }
            let id = outcome(&mut vm).unwrap().id;
            parent = track_changes.then_some(id);
            let parents: Vec<_> = chain.iter().filter(|_| track_changes).collect();
            check(&directory, &parents);
            chain.push(directory);
            wait_for_checks(&mut vm, output.path(), 9);
        }
        vm.kill();
    }
}

/// The memory does not fit, so the first copy fails while the guest is running.
#[test]
#[ignore = "needs a lab host"]
fn a_live_copy_that_fills_the_disk_leaves_empty_files() {
    let output = ScratchFile::new("live-copy-full");
    let full = SmallFileSystem::new("live-copy-full-disk", "4m");
    let directory = Directory(full.0.0.join("snapshot"));
    fs::create_dir(&directory.0).unwrap();
    let mut spec = spec_with_root();
    spec.memory.size = ByteSize::from_mib(128);
    spec.serial.output = SerialOutput::File;
    spec.serial.path = Some(output.path().to_owned());
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{REPLACE_AND_CHECK}\""));
    let mut vm = start(spec);
    wait_for_checks(&mut vm, output.path(), 1);
    vm.save(directory.files()).unwrap();
    let error = outcome(&mut vm).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotWritten, "{error}");
    for file in fs::read_dir(&directory.0).unwrap() {
        assert_eq!(file.unwrap().metadata().unwrap().len(), 0);
    }

    // The VM is unchanged, so the next snapshot is complete.
    full.resize("512m");
    vm.save(directory.files()).unwrap();
    outcome(&mut vm).unwrap();
    vm.kill();
    check(&directory, &[]);
}
