//! Snapshots in files, and restores from them.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, process, thread};

use kiln_error_codes::ErrorCode;
use kiln_snapshot::{
    CHANGED_PAGES_FILE, Checksum, Description, MEMORY_FILE, STATE_FILE, SnapshotId,
};
use kiln_spec::{
    DiskSpec, MemoryLoad, NetworkSpec, SavedClock, SavedMemory, SerialOutput, SpecOverrides,
    VmSpec, VsockSpec,
};
use kiln_units::ByteSize;
use kiln_vmm::{
    Action, ActionError, Groundwork, IncrementalFiles, Provisions, RestoreError, Saved, SavedVm,
    SnapshotError, SnapshotFiles, StopReason, Vm, VmState,
};

use serde_json::{Value, json};

use crate::machine::spec_with_root;
use crate::network_namespace::{self, ip};
use crate::scratch_file::ScratchFile;
use crate::vsock::ask;

/// The time limit for each step.
const DEADLINE: Duration = Duration::from_secs(60);

/// Counts in the guest forever.
const COUNT: &str = "i=0; while true; do echo COUNT $i; i=$((i + 1)); busybox usleep 5000; done";

/// A directory for a snapshot, which is removed on drop.
pub(crate) struct Directory(pub(crate) PathBuf);

impl Directory {
    pub(crate) fn new(name: &str) -> Self {
        Self::create(&env::temp_dir(), name)
    }

    /// Returns such a directory on persistent storage.
    pub(crate) fn on_storage(name: &str) -> Self {
        Self::create(Path::new("/var/tmp"), name)
    }

    fn create(parent: &Path, name: &str) -> Self {
        let path = parent.join(format!("kiln-{name}-{}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    /// Returns a path whose directory is created by other code.
    pub(crate) fn unmade(name: &str) -> Self {
        let directory = Self::new(name);
        fs::remove_dir(&directory.0).unwrap();
        directory
    }

    /// Creates the files of a snapshot.
    pub(crate) fn files(&self) -> SnapshotFiles {
        SnapshotFiles {
            state: File::create(self.0.join(STATE_FILE)).unwrap(),
            memory: File::create(self.0.join(MEMORY_FILE)).unwrap(),
            incremental: None,
            disks: BTreeMap::new(),
        }
    }

    /// Creates the files of an incremental snapshot with this parent.
    pub(crate) fn incremental_files(&self, parent: SnapshotId) -> SnapshotFiles {
        let changed_pages = File::create(self.0.join(CHANGED_PAGES_FILE)).unwrap();
        SnapshotFiles {
            incremental: Some(IncrementalFiles {
                parent,
                changed_pages,
            }),
            ..self.files()
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Returns a running VM that has counted for a short time.
fn counting(output: &Path) -> Vm {
    let mut spec: VmSpec = spec_with_root();
    spec.memory.size = ByteSize::from_mib(128);
    spec.serial.output = SerialOutput::File;
    spec.serial.path = Some(output.to_owned());
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{COUNT}\""));
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    wait_for_count(&mut vm, output, 3);
    vm
}

/// Returns the numbers in the output of a guest.
fn counts(output: &Path) -> Vec<u32> {
    let output = fs::read_to_string(output).unwrap();
    // The last line can be incomplete.
    let lines = output.split_inclusive('\n');
    let lines = lines.filter_map(|line| line.strip_suffix("\r\n")?.strip_prefix("COUNT "));
    let counts: Result<_, _> = lines.map(str::parse).collect();
    assert!(counts.is_ok(), "unexpected output: {output}");
    counts.unwrap_or_default()
}

/// Waits until a guest has counted to this number.
fn wait_for_count(vm: &mut Vm, output: &Path, count: u32) {
    let deadline = Instant::now() + DEADLINE;
    while counts(output).last().is_none_or(|last| *last < count) {
        vm.take_events();
        assert_eq!(vm.state(), VmState::Running, "{:?}", vm.stop_cause());
        assert!(Instant::now() < deadline, "the guest does not count");
        thread::sleep(Duration::from_millis(1));
    }
}

/// Waits until the snapshot of a VM is complete.
pub(crate) fn outcome(vm: &mut Vm) -> Result<Description, SnapshotError> {
    let deadline = Instant::now() + DEADLINE;
    loop {
        vm.take_events();
        if let Some(outcome) = vm.take_snapshot_outcome() {
            return outcome.map(|saved| match saved {
                Saved::Snapshot(description) => description,
                other => unreachable!("{other:?}"),
            });
        }
        assert!(Instant::now() < deadline, "the snapshot is not written");
        thread::sleep(Duration::from_millis(1));
    }
}

/// Restores a snapshot.
pub(crate) fn restore(directory: &Directory, memory: impl Into<SavedMemory>) -> Vm {
    let saved = SavedVm::open(&directory.0).unwrap();
    saved
        .restore(&memory.into(), SavedClock::CatchUp, None)
        .unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn a_saved_guest_continues_here_and_after_a_restore() {
    let (output, directory) = (ScratchFile::new("saved"), Directory::new("saved-vm"));
    let mut vm = counting(output.path());
    vm.save(directory.files()).unwrap();
    // The guest runs during most of the copy of its memory. The snapshot is from a later point in
    // time.
    assert_eq!(vm.state(), VmState::Running);
    let count = || *counts(output.path()).last().unwrap();
    let before = count();
    let description = outcome(&mut vm).unwrap();
    let saved_at = before..=count() + 3;
    assert_eq!(description.memory_bytes, 128 << 20);
    assert_eq!(vm.state(), VmState::Running);
    wait_for_count(&mut vm, output.path(), saved_at.end() + 20);
    vm.kill();
    drop(vm);

    // Unused memory is a hole.
    let memory = fs::metadata(directory.0.join(MEMORY_FILE)).unwrap();
    assert_eq!(memory.len(), 128 << 20);
    assert!(memory.blocks() * 512 < 96 << 20, "{}", memory.blocks());

    // The snapshot can be restored repeatedly, also with resources that were created in advance.
    let ahead = Provisions {
        groundwork: Some(Groundwork::ahead().unwrap()),
        ..Provisions::default()
    };
    for (load, provisions) in [
        (MemoryLoad::Lazy, Provisions::default()),
        (MemoryLoad::Eager, ahead),
    ] {
        // The last VM may have been killed in the middle of a line.
        File::create(output.path()).unwrap();
        let saved = SavedVm::open(&directory.0).unwrap();
        let restored = saved.restore(&load.into(), SavedClock::CatchUp, provisions);
        let mut vm = restored.unwrap();
        assert_eq!(vm.state(), VmState::Paused);
        vm.act(Action::Resume).unwrap();
        wait_until_longer(&mut vm, output.path(), 10);
        let counts = counts(output.path());
        // The first line is incomplete if the snapshot was taken in the middle of it.
        let next = counts[0];
        assert!(saved_at.contains(&next), "{next} is not in {saved_at:?}");
        assert!(counts.windows(2).all(|pair| pair[1] == pair[0] + 1));
        vm.kill();
    }
}

/// Waits until a guest has printed this number of lines.
fn wait_until_longer(vm: &mut Vm, output: &Path, length: usize) {
    let deadline = Instant::now() + DEADLINE;
    while counts(output).len() < length {
        vm.take_events();
        assert_eq!(vm.state(), VmState::Running, "{:?}", vm.stop_cause());
        assert!(Instant::now() < deadline, "the guest does not go on");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn the_valid_actions_during_a_snapshot() {
    let (output, directory) = (ScratchFile::new("saving"), Directory::new("saving-vm"));
    let mut vm = counting(output.path());

    // A paused VM does nothing before the snapshot.
    vm.act(Action::Pause).unwrap();
    vm.save(directory.files()).unwrap();
    for action in [Action::Start, Action::Resume, Action::ShutDown] {
        let error = vm.act(action).unwrap_err();
        assert!(matches!(error, ActionError::SnapshotInProgress), "{error}");
    }
    let other = Directory::new("saving-other");
    let error = vm.save(other.files()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotInProgress);
    // A client that pauses the VM during the snapshot finds it paused.
    vm.act(Action::Pause).unwrap();
    outcome(&mut vm).unwrap();
    assert_eq!(vm.state(), VmState::Paused);
    vm.act(Action::Resume).unwrap();

    // After a cancellation, the VM resumes immediately, and the result of the cancelled snapshot is
    // not reported for the next one.
    vm.save(other.files()).unwrap();
    vm.cancel_snapshot();
    assert_eq!(vm.state(), VmState::Running);
    assert!(vm.take_snapshot_outcome().is_none());
    let count = *counts(output.path()).last().unwrap();
    wait_for_count(&mut vm, output.path(), count + 5);
    let last = Directory::new("saving-last");
    vm.save(last.files()).unwrap();
    let description = outcome(&mut vm).unwrap();
    let saved = SavedVm::open(&last.0).unwrap();
    assert_eq!(saved.description(), &description);

    // A stop of the VM also cancels its snapshot.
    let killed = Directory::new("saving-killed");
    vm.save(killed.files()).unwrap();
    vm.kill();
    assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Killed);
    let error = outcome(&mut vm).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotInterrupted);
    let error = vm.save(Directory::new("saving-late").files()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::StateNotAllowed);
}

#[test]
#[ignore = "needs a lab host"]
fn a_failed_snapshot_does_not_change_the_vm() {
    let (output, directory) = (
        ScratchFile::new("unwritten"),
        Directory::new("unwritten-vm"),
    );
    let mut vm = counting(output.path());
    // Files that are not empty, and files of the wrong type.
    let wrong = directory.files();
    fs::write(directory.0.join(MEMORY_FILE), "mine").unwrap();
    let error = vm.save(wrong).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotWritten, "{error}");
    let kept = fs::read(directory.0.join(MEMORY_FILE)).unwrap();
    assert_eq!(kept, b"mine");
    let mut wrong = directory.files();
    wrong.memory = OpenOptions::new().write(true).open("/dev/null").unwrap();
    let error = vm.save(wrong).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotWritten, "{error}");
    assert_eq!(vm.state(), VmState::Running);

    // This error occurs only while the VM is paused.
    let mut wrong = directory.files();
    wrong.memory = File::open(directory.0.join(MEMORY_FILE)).unwrap();
    vm.save(wrong).unwrap();
    let error = outcome(&mut vm).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotNotWritten, "{error}");
    assert_eq!(vm.state(), VmState::Running);
    let count = *counts(output.path()).last().unwrap();
    wait_for_count(&mut vm, output.path(), count + 5);
}

/// Restores a snapshot with these overrides.
pub(crate) fn restore_with(directory: &Directory, overrides: Value) -> Result<Vm, RestoreError> {
    let mut saved = SavedVm::open(&directory.0)?;
    let overrides = SpecOverrides::from_value(overrides).unwrap();
    saved.override_spec(&overrides).unwrap();
    saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None)
}

/// Creates a snapshot of a paused VM.
pub(crate) fn save_paused(vm: &mut Vm, name: &str) -> Directory {
    let directory = Directory::new(name);
    vm.save(directory.files()).unwrap();
    outcome(vm).unwrap();
    directory
}

/// Returns a VM with a tap device, a disk and a vsock device, which runs commands.
fn connected(disk: &Path, socket: &Path) -> Vm {
    let mut spec = spec_with_root();
    spec.memory.size = ByteSize::from_mib(128);
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.disks.push(DiskSpec::new(disk));
    spec.networks.push(NetworkSpec {
        tap: Some("tap0".to_owned()),
        ..NetworkSpec::default()
    });
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..VsockSpec::default()
    });
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    ask(socket, "echo kept >/tmp/file");
    vm
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_can_have_other_host_resources() {
    network_namespace::enter_with_tap("tap0", "10.9.0.1/24");
    for (tap, mtu) in [("tap7", network_namespace::MTU), ("tap8", "1500")] {
        ip(&["tuntap", "add", tap, "mode", "tap", "vnet_hdr"]);
        ip(&["link", "set", tap, "mtu", mtu, "up"]);
    }
    ip(&["address", "add", "10.9.7.1/24", "dev", "tap7"]);
    let scratch = [
        "own-disk",
        "disk-copy",
        "longer-disk",
        "own-socket",
        "new-socket",
    ];
    let [disk, copy, longer, socket, other] = scratch.map(ScratchFile::new);
    let output = ScratchFile::new("new-output");
    fs::write(disk.path(), vec![b'a'; 1 << 20]).unwrap();
    fs::write(longer.path(), vec![b'a'; 2 << 20]).unwrap();
    let mut vm = connected(disk.path(), socket.path());
    vm.act(Action::Pause).unwrap();
    let directory = save_paused(&mut vm, "other-resources");
    fs::copy(disk.path(), copy.path()).unwrap();
    vm.act(Action::Resume).unwrap();

    let with = |tap: &str, disk: &Path| {
        json!({
            "disks": { "disk1": { "path": disk } },
            "networks": { "net0": { "tap": tap } },
            "vsock": { "socket": other.path() },
            "serial": { "output": "file", "path": output.path() },
        })
    };
    // Overrides that the guest would notice are refused, and the error names the device.
    for (overrides, device) in [
        (with("tap8", copy.path()), "net0"),
        (with("tap7", longer.path()), "disk1"),
    ] {
        let error = restore_with(&directory, overrides).unwrap_err();
        assert_eq!(error.code(), ErrorCode::StateNotRestorable, "{error}");
        assert!(error.to_string().contains(device), "{error}");
    }

    let mut restored = restore_with(&directory, with("tap7", copy.path())).unwrap();
    restored.act(Action::Resume).unwrap();
    let kept = "kept\n\nexit 0\n";
    assert_eq!(ask(other.path(), "busybox cat /tmp/file"), kept);
    let reach = "busybox ip address add 10.9.7.2/24 dev eth0; busybox ip link set eth0 up; \
        busybox ping -c 3 -i 0.1 -w 5 10.9.7.1";
    let ping = ask(other.path(), reach);
    assert!(ping.contains(" 0% packet loss"), "{ping}");
    let write = "echo restored | busybox dd of=/dev/vdb conv=fsync,notrunc 2>/dev/null";
    ask(other.path(), write);
    assert!(fs::read(copy.path()).unwrap().starts_with(b"restored\n"));
    assert!(fs::read(disk.path()).unwrap().starts_with(b"aaaa"));
    // The original VM was not affected.
    assert_eq!(ask(socket.path(), "busybox cat /tmp/file"), kept);
}

/// Returns the error code for a damaged snapshot.
fn problem(directory: &Directory) -> ErrorCode {
    let restored = SavedVm::open(&directory.0)
        .and_then(|saved| saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None));
    let error: RestoreError = restored.unwrap_err();
    println!("{error}");
    error.code()
}

/// Returns a state file with this change of its first line, whose checksum is valid again.
fn with_changed_description(state: &str, from: &str, to: &str) -> String {
    let (line, state) = state.split_once('\n').unwrap();
    let field = ",\"description_crc32\":\"";
    let (description, _) = line.split_once(field).unwrap();
    assert!(description.contains(from), "{description}");
    let description = description.replacen(from, to, 1);
    let checksum = Checksum::of(description.as_bytes());
    format!("{description}{field}{checksum}\"}}\n{state}")
}

#[test]
#[ignore = "needs a lab host"]
fn a_damaged_snapshot_is_refused() {
    let (output, directory) = (ScratchFile::new("broken"), Directory::new("broken-vm"));
    let mut vm = counting(output.path());
    vm.save(directory.files()).unwrap();
    outcome(&mut vm).unwrap();
    drop(vm);
    let (state_path, memory_path) = (directory.0.join(STATE_FILE), directory.0.join(MEMORY_FILE));
    let state = fs::read_to_string(&state_path).unwrap();

    let memory = OpenOptions::new().write(true).open(&memory_path).unwrap();
    memory.set_len(127 << 20).unwrap();
    assert_eq!(problem(&directory), ErrorCode::SnapshotDamaged);
    memory.set_len(128 << 20).unwrap();

    fs::write(&state_path, &state[..state.len() / 2]).unwrap();
    assert_eq!(problem(&directory), ErrorCode::SnapshotDamaged);
    fs::write(&state_path, "").unwrap();
    assert_eq!(problem(&directory), ErrorCode::SnapshotDamaged);
    fs::write(&state_path, "{}\n").unwrap();
    assert_eq!(problem(&directory), ErrorCode::SnapshotNotRead);
    let number = format!("\"kiln_snapshot\":{}", kiln_snapshot::format::NEWEST);
    let newer = state.replace(&number, "\"kiln_snapshot\":999");
    fs::write(&state_path, newer).unwrap();
    assert_eq!(problem(&directory), ErrorCode::SnapshotDamaged);
    let newer = with_changed_description(&state, &number, "\"kiln_snapshot\":999");
    fs::write(&state_path, newer).unwrap();
    assert_eq!(problem(&directory), ErrorCode::SnapshotFormatNotSupported);
    let architectures = ["\"x86_64\"", "\"aarch64\""];
    let (here, other) = if cfg!(target_arch = "x86_64") {
        (architectures[0], architectures[1])
    } else {
        (architectures[1], architectures[0])
    };
    let elsewhere = with_changed_description(&state, here, other);
    fs::write(&state_path, elsewhere).unwrap();
    assert_eq!(problem(&directory), ErrorCode::StateNotRestorable);
    fs::remove_file(&state_path).unwrap();
    assert_eq!(problem(&directory), ErrorCode::SnapshotNotRead);
}
