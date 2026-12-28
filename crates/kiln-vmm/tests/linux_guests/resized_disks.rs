//! Disks that are resized while the guest is running.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_spec::{DiskSpec, MemoryLoad, SerialOutput, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, Vm};

use crate::forks::confine;
use crate::machine::spec_with_root;
use crate::network_block_device::NetworkBlockDevice;
use crate::overlays::start;
use crate::snapshots::{Directory, restore, save_paused};
use crate::vsock::ask;

/// Returns a VM with a second disk, which runs commands.
fn spec_with_disk(files: &Directory, disk: &Path) -> (VmSpec, PathBuf) {
    let socket = files.0.join("socket");
    let mut spec = spec_with_root();
    spec.disks.push(DiskSpec::new(disk));
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    (spec, socket)
}

/// Checks the size of the disk in the guest, and that the guest can access the disk up to its end,
/// but not beyond.
///
/// Linux applies a new size in a kernel thread, some time after the interrupt.
#[track_caller]
fn check_size(socket: &Path, mebibytes: u32) {
    let size = u64::from(mebibytes) << 20;
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ask(socket, "busybox blockdev --getsize64 /dev/vdb").starts_with(&format!("{size}\n")) {
        assert!(Instant::now() < deadline, "the guest does not see {size}");
        thread::sleep(Duration::from_millis(10));
    }
    let output = ask(
        socket,
        &format!(
            "echo END{mebibytes} | busybox dd of=/dev/vdb bs=1M seek={} conv=sync,fsync 2>/dev/null; \
             echo 3 >/proc/sys/vm/drop_caches; \
             busybox dd if=/dev/vdb bs=1M skip={0} 2>/dev/null | busybox head -n 1; \
             busybox dd if=/dev/vdb bs=1M skip={0} 2>/dev/null | busybox wc -c",
            mebibytes - 1,
        ),
    );
    let expected = format!("END{mebibytes}\n{}\n", 1 << 20);
    assert!(output.starts_with(&expected), "{output}");
}

/// Resizes the disk to this number of MiB.
#[track_caller]
fn resize(vm: &mut Vm, mebibytes: u32) {
    let size = ByteSize::from_mib(mebibytes);
    vm.resize_disk("disk1", size).unwrap();
    assert_eq!(vm.disk_sizes().last(), Some(("disk1", size)));
}

/// Creates a file of this size.
fn set_length(path: &Path, mebibytes: u64) {
    let file = File::options().create(true).append(true).open(path);
    file.unwrap().set_len(mebibytes << 20).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_disk_grows_and_shrinks_under_a_guest() {
    let files = Directory::new("resized");
    let disk = files.0.join("disk");
    set_length(&disk, 32);
    let (spec, socket) = spec_with_disk(&files, &disk);
    let mut vm = start(spec);
    check_size(&socket, 32);
    // A thread with only the permissions that a resize requires.
    let mut vm = thread::spawn(move || {
        confine(&vm);
        resize(&mut vm, 64);
        vm
    })
    .join()
    .unwrap();
    assert_eq!(fs::metadata(&disk).unwrap().len(), 64 << 20);
    check_size(&socket, 64);

    let size = ByteSize::from_mib(16);
    let refused = vm.resize_disk("disk1", size).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::DiskSizeNotPossible, "{refused}");
    set_length(&disk, 16);
    resize(&mut vm, 16);
    check_size(&socket, 16);

    let refused = vm.resize_disk("disk2", size).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::InvalidValue);
    assert!(refused.to_string().ends_with("`disk0`, `disk1`"));

    // The last size also applies after a reboot.
    resize(&mut vm, 48);
    vm.kill();
    resize(&mut vm, 56);
    vm.act(Action::Start).unwrap();
    check_size(&socket, 56);
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_is_notified_of_a_new_disk_size() {
    let files = Directory::new("resized-saved");
    let disk = files.0.join("disk");
    set_length(&disk, 32);
    let (spec, socket) = spec_with_disk(&files, &disk);
    let mut vm = start(spec);
    check_size(&socket, 32);
    vm.act(Action::Pause).unwrap();
    // The guest is notified when it resumes.
    resize(&mut vm, 64);
    let saved = Directory::new("resized-snapshot");
    vm.save(saved.files()).unwrap();
    let refused = vm.resize_disk("disk1", ByteSize::from_mib(96)).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::SnapshotInProgress);
    crate::snapshots::outcome(&mut vm).unwrap();
    drop(vm);

    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    check_size(&socket, 64);
    vm.act(Action::Pause).unwrap();
    let again = save_paused(&mut vm, "resized-again");
    drop(vm);
    // The disk is resized again before the guest resumes.
    let mut vm = restore(&again, MemoryLoad::Lazy);
    resize(&mut vm, 80);
    vm.act(Action::Resume).unwrap();
    check_size(&socket, 80);
}

#[test]
#[ignore = "needs a lab host"]
fn a_disk_with_an_overlay_can_be_larger_than_its_image() {
    let files = Directory::new("larger");
    let disk = files.0.join("disk");
    set_length(&disk, 16);
    let (mut spec, socket) = spec_with_disk(&files, &disk);
    spec.disks[1].overlay = Some(files.0.join("overlay"));
    let without_size = spec.clone();
    spec.disks[1].size = Some(ByteSize::from_mib(32));
    let mut vm = start(spec);
    check_size(&socket, 32);
    // A thread with only the permissions that a resize requires.
    let mut vm = thread::spawn(move || {
        confine(&vm);
        resize(&mut vm, 64);
        vm
    })
    .join()
    .unwrap();
    check_size(&socket, 64);
    let refused = vm.resize_disk("disk1", ByteSize::from_mib(48)).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::DiskSizeNotPossible, "{refused}");
    vm.kill();
    drop(vm);

    // The overlay contains the size.
    let mut vm = start(without_size);
    assert_eq!(vm.disk_sizes().last().unwrap().1, ByteSize::from_mib(64));
    check_size(&socket, 64);
    vm.act(Action::Pause).unwrap();
    resize(&mut vm, 2048);
    let saved = save_paused(&mut vm, "larger-saved");
    vm.kill();
    drop(vm);
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    check_size(&socket, 2048);
    vm.kill();
    assert_eq!(fs::metadata(&disk).unwrap().len(), 16 << 20);
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_can_use_an_extended_block_device() {
    let files = Directory::new("resized-device");
    let mut device = NetworkBlockDevice::new();
    // The disk initially uses half of the device.
    let _served = device.serve(32 << 20, usize::MAX);
    device.resize(16 << 20);
    let (spec, socket) = spec_with_disk(&files, NetworkBlockDevice::path());
    let mut vm = start(spec);
    check_size(&socket, 16);
    let size = ByteSize::from_mib(32);
    let refused = vm.resize_disk("disk1", size).unwrap_err();
    let expected = "the block device has a size of 16MiB, not 32MiB";
    assert!(refused.to_string().ends_with(expected), "{refused}");
    device.resize(32 << 20);
    resize(&mut vm, 32);
    check_size(&socket, 32);
}
