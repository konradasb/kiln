//! Disks whose worker executes requests itself: writes to storage, or all requests on a host that
//! forbids `io_uring`.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::{env, thread};

use io_uring::IoUring;
use kiln_spec::MemoryLoad;
use kiln_vmm::Action;
use seccompiler::{BpfProgram, SeccompAction, SeccompFilter};

use crate::overlays::{serving, start};
use crate::scratch_file::ScratchFile;
use crate::several_queues::WRITE;
use crate::snapshots::{Directory, restore, save_paused};
use crate::vsock::ask;

/// Forbids `io_uring` to this thread and the threads that it starts, like the seccomp profile of a
/// container.
fn forbid_io_uring() {
    let filter = SeccompFilter::new(
        BTreeMap::from([(libc::SYS_io_uring_setup, Vec::new())]),
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM.cast_unsigned()),
        env::consts::ARCH.try_into().unwrap(),
    );
    let program: BpfProgram = filter.unwrap().try_into().unwrap();
    seccompiler::apply_filter(&program).unwrap();
    assert!(IoUring::new(1).is_err());
}

/// Verifies the data of a disk with two queues, whose overlay has this path, in a guest and in a
/// restored guest. `name` must be unique among all tests.
fn verify_disk(name: &str, overlay: &Path) {
    let files = Directory::new(name);
    let disk = ScratchFile::new(&format!("{name}-disk"));
    let image = File::create(disk.path()).unwrap();
    image.set_len(32 << 20).unwrap();
    let socket = files.0.join("socket");
    let mut spec = serving(disk.path(), overlay, &socket);
    spec.cpu.count = 2;
    spec.disks[1].queues = 2;
    let mut vm = start(spec);
    let output = ask(&socket, WRITE);
    assert!(output.contains("VERIFIED"), "{output}");
    let sum = || {
        ask(
            &socket,
            "echo 3 >/proc/sys/vm/drop_caches; busybox md5sum /dev/vdb",
        )
    };
    let content = sum();

    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, &format!("{name}-saved"));
    vm.kill();
    drop(vm);
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    assert_eq!(sum(), content);
    vm.kill();
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_uses_its_disks_without_io_uring() {
    let test = thread::spawn(|| {
        forbid_io_uring();
        let overlay = ScratchFile::new("synchronous-overlay");
        verify_disk("synchronous", overlay.path());
    });
    test.join().unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_writes_to_a_disk_on_storage() {
    let overlay = ScratchFile::on_storage("synchronous-writes-overlay");
    verify_disk("synchronous-writes", overlay.path());
}
