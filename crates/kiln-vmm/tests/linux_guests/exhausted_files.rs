//! A running guest on a host that has no free file descriptors for a while.

use std::fs::File;
use std::io::pipe;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixListener;
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_units::ByteSize;
use kiln_vmm::{Child, ChildVsock, NewOverlay, Vm, VmState};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

use crate::forks::{child, end, no_console};
use crate::overlays::{READ, empty_disk, serving, start, write};
use crate::own_process::{fork, has_run_alone};
use crate::saved_disks::{change, content};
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
    // All descriptors below this limit are in use. Linux rejects a request for a descriptor of at
    // least 3, as of `File::try_clone`, as invalid if the limit is not larger.
    let exhausted = Rlimit {
        current: Some(4),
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

/// The fork fails after the host has prepared a part of the child. The guest keeps its data, and
/// the same fork succeeds later.
#[test]
#[ignore = "needs a lab host"]
fn a_fork_succeeds_once_there_are_free_files() {
    if has_run_alone() {
        return;
    }
    let base = empty_disk("unforked-base");
    let directory = Directory::new("unforked");
    let at = |name: &str| directory.0.join(name);
    let mut spec = serving(base.path(), &at("first.overlay"), &at("parent"));
    spec.memory.size = ByteSize::from_mib(128);
    spec.lifecycle.forkable = true;
    let mut vm = start(spec);
    change(&at("parent"), "earlier");

    let (end_reader, end_writer) = pipe().unwrap();
    let overlay = |name: &str| NewOverlay::create(&at(name)).unwrap();
    // The process of the VM receives all these files before the fork.
    let new_child = |name: &str| Child {
        vsock: Some(ChildVsock {
            listener: UnixListener::bind(at(name)).unwrap(),
            path: at(name),
            guest_cid: None,
        }),
        overlays: vec![overlay(&format!("{name}.overlay"))],
        ..child(name, no_console(), end_reader.try_clone().unwrap().into())
    };
    let (refused, of_parent) = (new_child("refused"), overlay("second.overlay"));
    let next = File::open("/dev/null").unwrap().as_raw_fd();
    let limit = getrlimit(Resource::Nofile);
    let exhausted = Rlimit {
        current: Some(u64::try_from(next).unwrap()),
        ..limit
    };
    setrlimit(Resource::Nofile, exhausted).unwrap();
    let error = fork(&mut vm, vec![refused], vec![of_parent]).map(drop);
    setrlimit(Resource::Nofile, limit).unwrap();
    let error = error.unwrap_err();
    assert_eq!(error.code(), ErrorCode::HostExhausted, "{error}");
    assert_eq!(vm.state(), VmState::Running);
    wait_for_devices(&mut vm);
    assert_eq!(content(&at("parent")), "earlier");
    change(&at("parent"), "another");

    let (accepted, of_parent) = (new_child("accepted"), overlay("third.overlay"));
    let forked = fork(&mut vm, vec![accepted], vec![of_parent]).unwrap();
    let children = forked.children.into_iter().map(Result::unwrap);
    let processes = children.chain(forked.settler).collect();
    change(&at("parent"), "changed");
    assert_eq!(content(&at("accepted")), "another");
    drop(vm);
    end(processes, end_writer);
}
