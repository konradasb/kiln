//! Read-only disks with overlays.

use std::fs::{self, File};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_spec::{
    DiskSpec, MemoryLoad, OnStop, SavedClock, SerialOutput, SpecOverrides, VmSpec, VsockSpec,
};
use kiln_vmm::{Action, DeviceKind, MachineError, RestoreError, SavedVm, StopReason, Vm, VmState};
use rustix::process::{Resource, Rlimit, Signal, getrlimit, setrlimit};
use serde_json::json;
use vmm_sys_util::signal::block_signal;

use crate::confined_vm::{PATIENCE, wait_for};
use crate::hotplug::with_overlay;
use crate::machine::{run_script, spec_with_root};
use crate::own_process::has_run_alone;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, save_paused};
use crate::vsock::ask;

/// Returns a command that writes 7 letters to the second disk with direct I/O, without a flush.
pub(crate) fn write(text: &str) -> String {
    format!("echo {text} | busybox dd of=/dev/vdb bs=512 conv=sync oflag=direct 2>&1")
}

/// Waits until the guest can use a disk that was added as the second one, and runs a command that
/// writes to it. The guest creates the name of a disk shortly before a program can open the disk.
#[track_caller]
fn write_to_added(socket: &Path, command: &str) {
    wait_for(socket, "true </dev/vdb && echo open", "open");
    let written = ask(socket, command);
    assert!(written.ends_with("exit 0\n"), "{written}");
}

/// Reads the current contents of the second disk.
pub(crate) const READ: &str = "echo 3 >/proc/sys/vm/drop_caches; busybox head -c 7 /dev/vdb";

#[test]
#[ignore = "needs a lab host"]
fn linux_writes_to_an_overlay() {
    let overlays = ["first", "second"].map(|name| ScratchFile::new(&format!("overlay-{name}")));
    let run = |overlay: &ScratchFile| {
        let mut spec = spec_with_root();
        spec.disks[0].read_only = false;
        spec.disks[0].overlay = Some(overlay.path().to_owned());
        run_script(
            spec,
            "busybox mount -t proc proc /proc; busybox mount -o remount,rw /; echo line >>/lines; \
             echo LINES $(busybox wc -l </lines); busybox mount -o remount,ro /",
        )
    };
    // Both VMs share the same base disk, also with other tests.
    for count in 1..=2 {
        for overlay in &overlays {
            let output = run(overlay);
            assert!(output.contains(&format!("LINES {count}\r")), "{output}");
            assert!(!output.contains("EXT4-fs error"), "{output}");
        }
    }
    // With an empty overlay, the disk has its original contents.
    File::create(overlays[0].path()).unwrap();
    let output = run(&overlays[0]);
    assert!(output.contains("LINES 1\r"), "{output}");
}

/// Returns a VM that runs commands, and whose second disk has an overlay.
pub(crate) fn serving(base: &Path, overlay: &Path, socket: &Path) -> VmSpec {
    let mut spec = spec_with_root();
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    let mut second = DiskSpec::new(base);
    second.overlay = Some(overlay.to_owned());
    spec.disks.push(second);
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..VsockSpec::default()
    });
    spec
}

/// Starts a VM.
pub(crate) fn start(spec: VmSpec) -> Vm {
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    vm
}

/// Creates an empty disk.
pub(crate) fn empty_disk(name: &str) -> ScratchFile {
    let base = ScratchFile::new(name);
    let file = File::create(base.path()).unwrap();
    file.set_len(1 << 20).unwrap();
    base
}

#[test]
#[ignore = "needs a lab host"]
fn a_stopped_vm_has_a_complete_overlay() {
    let base = empty_disk("ending-base");
    let [overlay, socket] = ["ending-overlay", "ending-socket"].map(ScratchFile::new);
    for on_stop in [OnStop::Exit, OnStop::Stay] {
        let mut spec = serving(base.path(), overlay.path(), socket.path());
        spec.lifecycle.on_stop = Some(on_stop);
        let mut vm = start(spec.clone());
        let written = ask(socket.path(), &write("written"));
        assert!(written.ends_with("exit 0\n"), "{written}");
        vm.kill();
        assert_eq!(vm.state(), VmState::Stopped);
        drop(vm);

        let _vm = start(spec);
        assert_eq!(ask(socket.path(), READ), "written\nexit 0\n");
        File::create(overlay.path()).unwrap();
    }
    assert_eq!(fs::read(base.path()).unwrap(), vec![0; 1 << 20]);
}

/// Prepares this process for [`with_full_storage`]. This must precede the start of the VM, whose
/// threads inherit the blocked signal. The signal would end the process.
pub(crate) fn prepare_full_storage() {
    block_signal(Signal::XFSZ.as_raw()).unwrap();
}

/// Performs an operation while no file of this process can grow, as on a full disk. The calling
/// test must have started with [`has_run_alone`].
pub(crate) fn with_full_storage(operation: impl FnOnce()) {
    let limit = getrlimit(Resource::Fsize);
    let full = Rlimit {
        current: Some(0),
        ..limit
    };
    setrlimit(Resource::Fsize, full).unwrap();
    operation();
    setrlimit(Resource::Fsize, limit).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_stop_reports_lost_writes() {
    if has_run_alone() {
        return;
    }
    prepare_full_storage();
    let base = empty_disk("lost-base");
    let [overlay, socket] = ["lost-overlay", "lost-socket"].map(ScratchFile::new);
    let mut vm = start(serving(base.path(), overlay.path(), socket.path()));
    let written = ask(socket.path(), &write("written"));
    assert!(written.ends_with("exit 0\n"), "{written}");
    with_full_storage(|| vm.kill());
    let stop = vm.stop_cause().unwrap();
    assert_eq!(stop.reason, StopReason::Killed);
    let error = stop.error.as_ref().unwrap();
    assert!(
        matches!(error, MachineError::LastWritesLost { .. }),
        "{error}"
    );
    // The process still has the data, and a later stop writes it.
    vm.act(Action::Start).unwrap();
    assert_eq!(ask(socket.path(), READ), "written\nexit 0\n");
    vm.kill();
    assert!(vm.stop_cause().unwrap().error.is_none());
}

/// Waits until a VM no longer has its second disk.
fn wait_for_removal(vm: &mut Vm) {
    let deadline = Instant::now() + PATIENCE;
    while vm.spec().disks.len() > 1 {
        assert!(Instant::now() < deadline, "the disk stays");
        thread::sleep(Duration::from_millis(5));
        vm.take_events();
    }
}

/// Checks that the last writes to the removed disk `data` are lost.
#[track_caller]
fn check_lost_writes(vm: &Vm) {
    let lost: Vec<_> = vm.lost_writes().iter().collect();
    assert!(
        matches!(&lost[..], [(id, MachineError::LastWritesLost { .. })] if *id == "data"),
        "{lost:?}"
    );
}

#[test]
#[ignore = "needs a lab host"]
fn a_removed_disk_reports_lost_writes() {
    if has_run_alone() {
        return;
    }
    prepare_full_storage();
    let base = empty_disk("removed-base");
    let [overlay, socket] = ["removed-overlay", "removed-socket"].map(ScratchFile::new);
    let mut spec = serving(base.path(), overlay.path(), socket.path());
    spec.lifecycle.hotplug = true;
    spec.disks[1].id = Some("data".to_owned());
    let disk = spec.disks[1].clone();
    let mut vm = start(spec);
    let written = ask(socket.path(), &write("written"));
    assert!(written.ends_with("exit 0\n"), "{written}");
    assert!(vm.lost_writes().is_empty());
    with_full_storage(|| {
        vm.request_removal(DeviceKind::Disk, "data").unwrap();
        wait_for_removal(&mut vm);
    });
    check_lost_writes(&vm);

    // A new disk with the ID has nothing to do with the old one.
    vm.add_disk(disk.clone(), with_overlay(&disk)).unwrap();
    assert!(vm.lost_writes().is_empty());
    write_to_added(socket.path(), &write("written"));
    vm.request_removal(DeviceKind::Disk, "data").unwrap();
    wait_for_removal(&mut vm);
    assert!(vm.lost_writes().is_empty());

    // The end of the VM completes the removal if the guest does not react.
    vm.add_disk(disk.clone(), with_overlay(&disk)).unwrap();
    // The overlay already has the first block, so only a write to another one can be lost.
    let written =
        "echo another | busybox dd of=/dev/vdb bs=512 seek=1024 conv=sync oflag=direct 2>&1";
    write_to_added(socket.path(), written);
    vm.act(Action::Pause).unwrap();
    vm.request_removal(DeviceKind::Disk, "data").unwrap();
    with_full_storage(|| vm.kill());
    assert_eq!(vm.spec().disks.len(), 1);
    check_lost_writes(&vm);
}

#[test]
#[ignore = "needs a lab host"]
fn a_disk_without_a_free_slot_leaves_its_overlay_empty() {
    let base = empty_disk("slotless-base");
    let [first, socket] = ["slotless-overlay", "slotless-socket"].map(ScratchFile::new);
    let mut spec = serving(base.path(), first.path(), socket.path());
    spec.lifecycle.hotplug = true;
    let disk = spec.disks[1].clone();
    let mut vm = start(spec);
    let mut overlays = Vec::new();
    // The PCI bus has 31 slots.
    let error = (0..=31).find_map(|number| {
        let overlay = ScratchFile::new(&format!("slotless-overlay-{number}"));
        let disk = DiskSpec {
            id: Some(format!("added{number}")),
            overlay: Some(overlay.path().to_owned()),
            ..disk.clone()
        };
        overlays.push(overlay);
        vm.add_disk(disk.clone(), with_overlay(&disk)).err()
    });
    let error = error.unwrap();
    assert!(error.to_string().contains("devices"), "{error}");
    let is_empty = |overlay: &ScratchFile| fs::metadata(overlay.path()).unwrap().len() == 0;
    let (refused, added) = overlays.split_last().unwrap();
    assert!(is_empty(refused));
    assert!(!added.iter().any(is_empty));
}

#[test]
#[ignore = "needs a lab host"]
fn an_overlay_of_a_paused_vm_can_be_copied() {
    let base = empty_disk("copied-base");
    let names = ["copied-overlay", "copy", "copied-socket", "copy-socket"];
    let [overlay, copy, socket, other] = names.map(ScratchFile::new);
    let mut vm = start(serving(base.path(), overlay.path(), socket.path()));
    ask(socket.path(), &write("written"));
    vm.act(Action::Pause).unwrap();
    let directory = save_paused(&mut vm, "copied-vm");
    fs::copy(overlay.path(), copy.path()).unwrap();
    vm.act(Action::Resume).unwrap();

    let restore = |directory: &Directory, overlay: &Path| {
        let mut saved = SavedVm::open(&directory.0)?;
        let overrides = SpecOverrides::from_value(json!({
            "disks": { "disk1": { "overlay": overlay } },
            "vsock": { "socket": other.path() },
        }));
        saved.override_spec(&overrides.unwrap()).unwrap();
        saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None)
    };
    // Without the overlay, the guest would miss its own writes.
    let missing = ScratchFile::new("missing-overlay");
    let error: RestoreError = restore(&directory, missing.path()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::DiskNotOpened, "{error}");
    File::create(missing.path()).unwrap();
    let error = restore(&directory, missing.path()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::OverlayNotUsable, "{error}");
    let is_named = matches!(&error, RestoreError::Machine(MachineError::Overlay { path, .. })
        if path == missing.path());
    assert!(is_named, "{error}");

    let mut restored = restore(&directory, copy.path()).unwrap();
    restored.act(Action::Resume).unwrap();
    assert_eq!(ask(other.path(), READ), "written\nexit 0\n");
    ask(other.path(), &write("changed"));
    assert_eq!(ask(other.path(), READ), "changed\nexit 0\n");
    assert_eq!(ask(socket.path(), READ), "written\nexit 0\n");
}
