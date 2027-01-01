//! A running guest on a host that has no free file descriptors for a while.

use std::thread;
use std::time::{Duration, Instant};

use kiln_vmm::{Vm, VmState};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

use crate::overlays::{READ, empty_disk, serving, start, write};
use crate::own_process::has_run_alone;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, outcome};
use crate::vsock::ask;

/// The maximum time until the devices serve the guest again.
const PATIENCE: Duration = Duration::from_secs(10);

/// Waits until no device waits for a file descriptor. The caller must not use a VM with files that
/// need regular checks.
fn wait_for_devices(vm: &mut Vm) {
    let deadline = Instant::now() + PATIENCE;
    while vm.time_to_next_check().is_some() {
        assert!(Instant::now() < deadline, "a device still waits");
        thread::sleep(Duration::from_millis(10));
        vm.take_events();
    }
}

/// The disks need descriptors for each new session, and Linux does not reset a disk by itself.
#[test]
#[ignore = "needs a lab host"]
fn a_guest_keeps_its_disks_after_a_snapshot_without_free_files() {
    if has_run_alone() {
        return;
    }
    let base = empty_disk("exhausted-base");
    let [overlay, socket] = ["exhausted-overlay", "exhausted-socket"].map(ScratchFile::new);
    let mut vm = start(serving(base.path(), overlay.path(), socket.path()));
    let written = ask(socket.path(), &write("written"));
    assert!(written.ends_with("exit 0\n"), "{written}");
    assert!(vm.time_to_next_check().is_none());

    let directory = Directory::new("exhausted");
    let files = directory.files();
    let limit = getrlimit(Resource::Nofile);
    let exhausted = Rlimit {
        current: Some(3),
        ..limit
    };
    setrlimit(Resource::Nofile, exhausted).unwrap();
    // The snapshot itself can fail, but the guest must continue in both cases.
    let saved = vm.save(files).and_then(|()| outcome(&mut vm));
    println!("{saved:?}");
    assert_eq!(vm.state(), VmState::Running);
    assert!(vm.time_to_next_check().is_some(), "no device waits");
    setrlimit(Resource::Nofile, limit).unwrap();

    wait_for_devices(&mut vm);
    assert_eq!(ask(socket.path(), READ), "written\nexit 0\n");
    let written = ask(socket.path(), &write("another"));
    assert!(written.ends_with("exit 0\n"), "{written}");
    vm.kill();
}
