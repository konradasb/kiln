//! Read-only disks with overlays.

use std::fs::{self, File};
use std::path::Path;

use kiln_error_codes::ErrorCode;
use kiln_spec::{
    DiskSpec, MemoryLoad, OnStop, SavedClock, SerialOutput, SpecOverrides, VmSpec, VsockSpec,
};
use kiln_vmm::{Action, MachineError, RestoreError, SavedVm, Vm, VmState};
use serde_json::json;

use crate::machine::{run_script, spec_with_root};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, save_paused};
use crate::vsock::ask;

/// Returns a command that writes 7 letters to the second disk with direct I/O, without a flush.
pub(crate) fn write(text: &str) -> String {
    format!("echo {text} | busybox dd of=/dev/vdb bs=512 conv=sync oflag=direct 2>&1")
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
