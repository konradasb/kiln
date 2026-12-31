//! Pmem devices that are added to a running Linux guest, and removed from it.

use std::fs::{self, File};
use std::io::pipe;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_spec::{OnReboot, PmemSpec};
use kiln_vmm::{
    Action, Child, ChildVsock, DeviceChange, DeviceKind, HotplugError, PlugChange, Vm, VmState,
};
use serde_json::json;

use crate::confined_vm::{ConfinedVm, PATIENCE, wait_for};
use crate::forks::{child, confine, end, no_console};
use crate::hotplug::{hotplug_spec, start};
use crate::migration::{migrate, moved};
use crate::overlays;
use crate::own_process::{fork, has_run_alone};
use crate::pmem::{DONE, device, ext4, image, write_with_syncs};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, restore_with, save_paused};
use crate::vsock::ask;

/// Lists the pmem devices of the guest.
pub(crate) const LIST_IMAGES: &str = "cd /sys/block; for image in pmem*; do echo $image; done";

/// The output of [`LIST_IMAGES`] without such a device.
pub(crate) const NO_IMAGES: &str = "pmem*\n";

/// Drops the clean pages of the guest's files.
const FORGET_FILES: &str = "echo 3 >/proc/sys/vm/drop_caches";

impl ConfinedVm {
    /// Adds a pmem device.
    #[track_caller]
    pub(crate) fn add_pmem(
        &self,
        id: &str,
        image: &Path,
        read_only: bool,
    ) -> Result<(), HotplugError> {
        let (spec, file) = extra(id, image, read_only);
        self.call(move |vm| vm.add_pmem(spec, file))
    }

    /// Adds a pmem device whose image another device of this VM has just released. The last user of
    /// the image, such as a transfer of a disk, can need a moment longer.
    ///
    /// The calling test must have started with [`has_run_alone`]. The servers of another VM in the
    /// same process would inherit the image, and keep it locked until that VM ends.
    #[track_caller]
    pub(crate) fn add_pmem_again(&self, id: &str, image: &Path) {
        let deadline = Instant::now() + PATIENCE;
        while let Err(error) = self.add_pmem(id, image, false) {
            assert_eq!(error.code(), ErrorCode::DiskInUse, "{error}");
            assert!(Instant::now() < deadline, "the image stays locked");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Requests the removal of a pmem device, and waits until only the others are in the spec.
    #[track_caller]
    pub(crate) fn remove_pmem(&self, id: &'static str, others: &[&str]) {
        self.call(move |vm| vm.request_removal(DeviceKind::Pmem, id))
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        while self.call(|vm| ids(vm)) != others {
            assert!(Instant::now() < deadline, "the device stays");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Returns the spec of a device, and its open image.
fn extra(id: &str, image: &Path, read_only: bool) -> (PmemSpec, OwnedFd) {
    let mut options = File::options();
    let file = options.read(true).write(!read_only).open(image).unwrap();
    let spec = PmemSpec {
        id: Some(id.to_owned()),
        ..device(image, read_only)
    };
    (spec, file.into())
}

/// Returns the IDs of the pmem devices in the spec.
fn ids(vm: &Vm) -> Vec<String> {
    let devices = vm.spec().pmem.iter();
    devices.map(|device| device.id.clone().unwrap()).collect()
}

/// Requests the removal of a pmem device of a VM without a thread of its own, and waits until the
/// guest has released it.
#[track_caller]
fn remove(vm: &mut Vm, id: &str) {
    vm.request_removal(DeviceKind::Pmem, id).unwrap();
    let deadline = Instant::now() + PATIENCE;
    while ids(vm).iter().any(|known| known == id) {
        assert!(Instant::now() < deadline, "the device stays");
        thread::sleep(Duration::from_millis(5));
        vm.take_events();
    }
}

/// Mounts the only device that is not mounted yet with DAX, and prints `mounted`. Linux can reuse
/// the name of a removed device or choose a new one.
pub(crate) fn mount_new(directory: &str) -> String {
    format!(
        "busybox mkdir -p /tmp/{directory}; for image in /dev/pmem*; do \
         if ! busybox grep -q $image /proc/mounts; then \
         busybox mount -t ext4 -o dax=always $image /tmp/{directory} && echo mounted; fi; done"
    )
}

/// Unmounts a device.
pub(crate) fn unmount(directory: &str) -> String {
    format!("busybox umount /tmp/{directory}")
}

/// Returns whether this process has mapped an image.
fn is_mapped(image: &Path) -> bool {
    let inode = fs::metadata(image).unwrap().ino().to_string();
    let maps = fs::read_to_string("/proc/self/maps").unwrap();
    maps.lines()
        .any(|line| line.split_whitespace().nth(4) == Some(&inode))
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_uses_a_pmem_device_while_it_has_it() {
    if has_run_alone() {
        return;
    }
    let files = Directory::new("pmem-hotplug");
    let image = ext4("pmem-hotplug");
    let (spec, socket) = hotplug_spec(&files);
    let vm = start(spec);
    wait_for(&socket, LIST_IMAGES, NO_IMAGES);
    for (round, earlier) in ["", "0\n", "0\n1\n"].into_iter().enumerate() {
        // This also shows that the VM has unlocked the image since the last round.
        vm.add_pmem_again("extra", image.path());
        wait_for(&socket, &mount_new("m"), "mounted");
        // The root disk writes directly to the image, because fio maps the file as its buffer.
        let copy = "busybox dd if=/dev/zero of=/tmp/m/buffer bs=1M count=2 2>/dev/null; \
                    fio --name=x --filename=/dev/vda --readonly --rw=read --bs=2M --size=2M \
                    --direct=1 --ioengine=psync --mem=mmapshared:/tmp/m/buffer >/dev/null; \
                    busybox cmp -n 2097152 /tmp/m/buffer /dev/vda && echo same";
        assert_eq!(ask(&socket, copy), format!("same\n{DONE}"));
        let write = format!(
            "busybox cat /tmp/m/rounds; echo {round} >>/tmp/m/rounds; {}",
            unmount("m")
        );
        let output = ask(&socket, &write);
        assert!(output.contains(&format!("{earlier}{DONE}")), "{output}");
        assert!(is_mapped(image.path()));
        vm.remove_pmem("extra", &[]);
        wait_for(&socket, LIST_IMAGES, NO_IMAGES);
        // The disk is idle, and does not keep its last buffer.
        assert!(!is_mapped(image.path()));
    }
    assert_eq!(vm.call(|vm| vm.state()), VmState::Running);
    let changes = vm.call(Vm::take_device_changes);
    let expected = |change| DeviceChange {
        kind: DeviceKind::Pmem,
        id: "extra".to_owned(),
        change,
    };
    let round = [expected(PlugChange::Added), expected(PlugChange::Removed)];
    assert_eq!(changes, [round.clone(), round.clone(), round].concat());
}

/// The disk can still write to the image while the guest releases the device.
#[test]
#[ignore = "needs a lab host"]
fn a_pmem_device_can_leave_during_transfers_of_a_disk() {
    if has_run_alone() {
        return;
    }
    let files = Directory::new("pmem-busy");
    let image = ext4("pmem-busy");
    let (spec, socket) = hotplug_spec(&files);
    let vm = start(spec);
    for _ in 0..3 {
        vm.add_pmem_again("extra", image.path());
        wait_for(&socket, &mount_new("m"), "mounted");
        let transfer = "busybox dd if=/dev/zero of=/tmp/m/buffer bs=1M count=16 2>/dev/null; \
                        fio --name=x --filename=/dev/vda --readonly --rw=randread --bs=64k \
                        --iodepth=32 --direct=1 --ioengine=libaio --time_based --runtime=60 \
                        --mem=mmapshared:/tmp/m/buffer >/dev/null 2>&1 & echo started";
        assert!(ask(&socket, transfer).starts_with("started"));
        thread::sleep(Duration::from_millis(300));
        let leave = "busybox killall -9 fio; until busybox umount /tmp/m; do :; done; echo left";
        assert!(ask(&socket, leave).contains("left"));
        vm.remove_pmem("extra", &[]);
        wait_for(&socket, LIST_IMAGES, NO_IMAGES);
        assert_eq!(vm.call(|vm| vm.state()), VmState::Running);
    }
    let read = ask(&socket, "busybox head -c 1048576 /dev/vda | busybox wc -c");
    assert!(read.starts_with("1048576"), "{read}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_reboot_completes_the_removal_of_a_pmem_device() {
    let files = Directory::new("pmem-reboot");
    let leaving = image("pmem-leaving", 4 << 20);
    let staying = image("pmem-staying", 6 << 20);
    let (mut spec, socket) = hotplug_spec(&files);
    spec.lifecycle.on_reboot = OnReboot::Restart;
    let vm = start(spec);
    wait_for(&socket, LIST_IMAGES, NO_IMAGES);
    vm.add_pmem("leaving", leaving.path(), false).unwrap();
    vm.add_pmem("staying", staying.path(), true).unwrap();
    wait_for(&socket, LIST_IMAGES, "pmem0\npmem1\n");
    vm.call(|vm| {
        vm.request_removal(DeviceKind::Pmem, "leaving").unwrap();
        vm.kill();
        vm.act(Action::Start).unwrap();
    });
    assert_eq!(vm.call(|vm| ids(vm)), ["staying"]);
    assert!(!is_mapped(leaving.path()));
    wait_for(&socket, LIST_IMAGES, "pmem0\n\nexit");
    let sectors = ask(&socket, "busybox cat /sys/block/pmem0/size");
    assert_eq!(sectors, format!("{}\n{DONE}", (6 << 20) / 512));
}

/// Without their addresses, the restored VM would map the remaining images at other places.
#[test]
#[ignore = "needs a lab host"]
fn a_moved_guest_finds_its_images_at_the_same_addresses() {
    if has_run_alone() {
        return;
    }
    let files = Directory::new("pmem-moved-guest");
    let (first, second) = (ext4("pmem-first"), ext4("pmem-second"));
    let (spec, socket) = hotplug_spec(&files);
    let mut vm = overlays::start(spec);
    for (id, image, directory) in [("first", &first, "one"), ("second", &second, "two")] {
        let (spec, file) = extra(id, image.path(), false);
        vm.add_pmem(spec, file).unwrap();
        wait_for(&socket, &mount_new(directory), "mounted");
    }
    assert_eq!(ask(&socket, &unmount("one")), DONE);
    remove(&mut vm, "first");
    // The guest has not flushed this file.
    assert_eq!(ask(&socket, "echo saved >/tmp/two/name"), DONE);
    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, "pmem-hotplug-snapshot");
    drop(vm);

    let restored = files.0.join("restored");
    let mut vm = restore_with(&saved, moved(&restored)).unwrap();
    vm.act(Action::Resume).unwrap();
    let change = "busybox cat /tmp/two/name; echo changed >/tmp/two/name; busybox sync";
    assert_eq!(ask(&restored, change), format!("saved\n{DONE}"));

    // The new device gets the free address before the other one.
    let (spec, file) = extra("third", first.path(), false);
    vm.add_pmem(spec, file).unwrap();
    wait_for(&restored, &mount_new("three"), "mounted");
    assert_eq!(ask(&restored, "echo third >/tmp/three/name"), DONE);
    let migrated = files.0.join("migrated");
    let (sent, arrived) = migrate(&mut vm, moved(&migrated));
    assert_eq!(sent, Ok(()));
    let mut vm = arrived.unwrap();
    assert_eq!(ids(&vm), ["second", "third"]);
    let read = "busybox cat /tmp/two/name /tmp/three/name";
    assert_eq!(ask(&migrated, read), format!("changed\nthird\n{DONE}"));
    assert_eq!(ask(&migrated, &unmount("two")), DONE);
    remove(&mut vm, "second");
    let read = "busybox cat /tmp/three/name";
    assert_eq!(ask(&migrated, read), format!("third\n{DONE}"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_has_the_added_pmem_devices_of_its_parent() {
    if has_run_alone() {
        return;
    }
    let files = Directory::new("pmem-hotplug-fork");
    let images = ["one", "two"].map(|name| {
        let image = image(&format!("pmem-fork-{name}"), 4 << 20);
        fs::write(image.path(), name.repeat((4 << 20) / name.len())).unwrap();
        image
    });
    let (mut spec, socket) = hotplug_spec(&files);
    spec.lifecycle.forkable = true;
    let mut vm = overlays::start(spec);
    let (writable, file) = extra("writable", images[0].path(), false);
    let refused = vm.add_pmem(writable, file).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::InvalidValue, "{refused}");
    for (id, image) in ["one", "two"].into_iter().zip(&images) {
        let (spec, file) = extra(id, image.path(), true);
        vm.add_pmem(spec, file).unwrap();
    }
    wait_for(&socket, LIST_IMAGES, "pmem0\npmem1\n");
    remove(&mut vm, "one");
    let read = format!("{FORGET_FILES}; busybox head -c 3 /dev/pmem[0-9]");
    assert_eq!(ask(&socket, &read), format!("two{DONE}"));

    let (end_reader, end_writer) = pipe().unwrap();
    let forked_socket = files.0.join("child");
    let vsock = ChildVsock {
        listener: UnixListener::bind(&forked_socket).unwrap(),
        path: PathBuf::clone(&forked_socket),
        guest_cid: None,
    };
    let console = no_console();
    let (children, vm) = thread::spawn(move || {
        confine(&vm);
        let child = Child {
            vsock: Some(vsock),
            ..child("child", console, OwnedFd::from(end_reader))
        };
        let forked = fork(&mut vm, vec![child], Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    })
    .join()
    .unwrap();
    for socket in [&socket, &forked_socket] {
        assert_eq!(ask(socket, &read), format!("two{DONE}"));
    }
    drop(vm);
    end(children, end_writer);
}

#[test]
#[ignore = "needs a lab host"]
fn an_unsuitable_image_does_not_change_a_running_vm() {
    let files = Directory::new("pmem-refused");
    let (spec, socket) = hotplug_spec(&files);
    let vm = start(spec);
    let good = ext4("pmem-suitable");
    let partial = image("pmem-partial-hotplug", (4 << 20) + 4096);
    // The file is sparse. A guest with these addresses would need a processor with 52 bits.
    let large = image("pmem-large-hotplug", 12 << 40);
    let code = |id: &str, path: &Path| vm.add_pmem(id, path, false).unwrap_err().code();
    assert_eq!(
        code("partial", partial.path()),
        ErrorCode::ImageSizeNotSupported
    );
    assert_eq!(code("large", large.path()), ErrorCode::AddressesTooShort);
    assert!(!is_mapped(large.path()));
    vm.add_pmem("extra", good.path(), false).unwrap();
    assert_eq!(code("extra", large.path()), ErrorCode::DeviceExists);
    assert_eq!(code("other", good.path()), ErrorCode::DiskInUse);
    let missing = vm
        .call(|vm| vm.request_removal(DeviceKind::Pmem, "other"))
        .unwrap_err();
    assert_eq!(missing.code(), ErrorCode::DeviceNotFound);
    assert_eq!(vm.call(|vm| ids(vm)), ["extra"]);
    wait_for(&socket, &mount_new("m"), "mounted");
    assert_eq!(ask(&socket, &unmount("m")), DONE);
}

/// All slots are in use, so the failure occurs after the image was mapped.
#[test]
#[ignore = "needs a lab host"]
fn a_failed_connection_releases_the_image() {
    let files = Directory::new("pmem-no-slot");
    let images: Vec<_> = (0..40)
        .map(|number| image(&format!("pmem-slot-{number}"), 2 << 20))
        .collect();
    let (spec, socket) = hotplug_spec(&files);
    let vm = start(spec);
    // Otherwise the guest could find an added disk before its root disk.
    wait_for(&socket, LIST_IMAGES, NO_IMAGES);
    let mut free = images.iter();
    // The spec limits the number of pmem devices, but not that of disks.
    for number in 0..8 {
        let image = free.next().unwrap();
        vm.add_pmem(&format!("pmem{number}"), image.path(), false)
            .unwrap();
    }
    let ninth = free.next().unwrap();
    let error = vm.add_pmem("pmem8", ninth.path(), false).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidValue, "{error}");
    vm.remove_pmem(
        "pmem7",
        &[
            "pmem0", "pmem1", "pmem2", "pmem3", "pmem4", "pmem5", "pmem6",
        ],
    );
    let mut disks = free.enumerate();
    let is_added = |(number, disk): (usize, &ScratchFile)| {
        let id = format!("filler{number}");
        vm.add_disk(&id, disk.path()).is_ok()
    };
    while disks.next().is_some_and(is_added) {}
    assert!(disks.next().is_some(), "there are more slots than disks");
    let refused = vm.add_pmem("pmem7", ninth.path(), false).unwrap_err();
    assert!(!is_mapped(ninth.path()), "{refused}");
    wait_for(&socket, "echo running", "running\n");
}

/// The options in the request apply to the device from the start.
#[test]
#[ignore = "needs a lab host"]
fn an_added_device_has_a_rate_limit() {
    let files = Directory::new("pmem-limit-hotplug");
    let image = image("pmem-limit-hotplug", 4 << 20);
    let (spec, socket) = hotplug_spec(&files);
    let vm = start(spec);
    let (mut spec, file) = extra("extra", image.path(), false);
    spec.rate_limit =
        Some(serde_json::from_value(json!({ "operations": 4, "operations_burst": 1 })).unwrap());
    vm.call(move |vm| vm.add_pmem(spec, file)).unwrap();
    wait_for(&socket, LIST_IMAGES, "pmem0\n");
    let started = Instant::now();
    assert_eq!(ask(&socket, &write_with_syncs(5)), DONE);
    assert!(started.elapsed() >= Duration::from_millis(750));
}
