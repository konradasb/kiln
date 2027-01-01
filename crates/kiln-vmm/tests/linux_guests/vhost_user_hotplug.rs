//! vhost-user devices that are added to a running Linux guest, and removed from it.

use std::fs::File;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_spec::VhostUserSpec;
use kiln_vhost_user::TestBackEnd;
use kiln_vmm::{Action, BackEndFiles, DeviceChange, DeviceKind, HotplugError, PlugChange, VmState};
use serde_json::json;

use crate::confined_vm::{ConfinedVm, PATIENCE, wait_for};
use crate::hotplug::{LIST_DISKS, NO_DISKS, hotplug_spec, start};
use crate::own_process::has_run_alone;
use crate::pmem::{self, DONE, ext4};
use crate::pmem_hotplug::{LIST_IMAGES, NO_IMAGES};
use crate::snapshots::{Directory, restore_with};
use crate::vhost_user::{FEATURES, SAME, WRITE, device, disk};
use crate::vsock::ask;

/// Returns the spec of the disk of the back end at this path.
pub(crate) fn extra(path: &Path) -> VhostUserSpec {
    VhostUserSpec {
        id: Some("extra".to_owned()),
        ..device("block", path)
    }
}

/// Adds a device over a connection to its back end.
pub(crate) fn add(
    vm: &ConfinedVm,
    device: VhostUserSpec,
    connection: UnixStream,
) -> Result<(), HotplugError> {
    let directory = File::open(device.socket.parent().unwrap()).unwrap();
    let back_end = BackEndFiles {
        connection: connection.into(),
        directory: directory.into(),
    };
    vm.call(move |vm| vm.add_vhost_user(device, back_end))
}

/// Connects to a back end like a client of the API.
pub(crate) fn connect(path: &Path) -> UnixStream {
    let connection = UnixStream::connect(path).unwrap();
    connection.set_nonblocking(true).unwrap();
    connection
}

/// Requests the removal of the added device, and waits until the guest has released it.
#[track_caller]
fn remove(vm: &ConfinedVm) {
    vm.call(|vm| vm.request_removal(DeviceKind::VhostUser, "extra"))
        .unwrap();
    let deadline = Instant::now() + PATIENCE;
    while !vm.call(|vm| vm.spec().vhost_user.is_empty()) {
        assert!(Instant::now() < deadline, "the device stays");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_uses_a_vhost_user_device_while_it_has_it() {
    let files = Directory::new("vhost-user-hotplug");
    let path = files.0.join("disk");
    let service = disk();
    let mut back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
    let (mut spec, socket) = hotplug_spec(&files);
    spec.memory.shared = true;
    let vm = start(spec);
    for _ in 0..2 {
        wait_for(&socket, LIST_DISKS, NO_DISKS);
        add(&vm, extra(&path), connect(&path)).unwrap();
        wait_for(&socket, LIST_DISKS, "vdb");
        assert_eq!(ask(&socket, WRITE), SAME);
        // The confined VM connects again through the ring server.
        drop(back_end);
        back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
        assert_eq!(ask(&socket, WRITE), SAME);
        assert_eq!(back_end.connection_count(), 1);
        let duplicate = add(&vm, extra(&path), connect(&path)).unwrap_err();
        assert_eq!(duplicate.code(), ErrorCode::DeviceExists);
        remove(&vm);
    }
    let change = |change| DeviceChange {
        kind: DeviceKind::VhostUser,
        id: "extra".to_owned(),
        change,
    };
    let round = [change(PlugChange::Added), change(PlugChange::Removed)];
    let changes = vm.call(kiln_vmm::Vm::take_device_changes);
    assert_eq!(changes, [round.clone(), round].concat());
}

#[test]
#[ignore = "needs a lab host"]
fn vhost_user_and_pmem_devices_are_removed_in_any_order() {
    if has_run_alone() {
        return;
    }
    let files = Directory::new("vhost-user-order");
    let path = files.0.join("disk");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let image = ext4("vhost-user-order");
    let (mut spec, socket) = hotplug_spec(&files);
    spec.memory.shared = true;
    spec.pmem.push(pmem::device(image.path(), false));
    let vm = start(spec);
    add(&vm, extra(&path), connect(&path)).unwrap();
    wait_for(&socket, LIST_DISKS, "vdb");
    assert_eq!(ask(&socket, LIST_IMAGES), format!("pmem0\n{DONE}"));
    vm.remove_pmem("pmem0", &[]);
    wait_for(&socket, LIST_IMAGES, NO_IMAGES);
    assert_eq!(ask(&socket, WRITE), SAME);
    // The back end can have the image until it has received the new memory.
    vm.add_pmem_again("later", image.path());
    wait_for(&socket, LIST_IMAGES, "pmem");
    remove(&vm);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    drop(back_end);
    // No back end has to receive the memory without this image.
    vm.remove_pmem("later", &[]);
}

#[test]
#[ignore = "needs a lab host"]
fn an_added_device_is_in_a_snapshot() {
    let files = Directory::new("vhost-user-hotplug-saved");
    let path = files.0.join("disk");
    let service = disk();
    let back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
    let (mut spec, socket) = hotplug_spec(&files);
    spec.memory.shared = true;
    let vm = start(spec);
    add(&vm, extra(&path), connect(&path)).unwrap();
    wait_for(&socket, LIST_DISKS, "vdb");
    assert_eq!(ask(&socket, WRITE), SAME);
    vm.call(|vm| vm.act(Action::Pause)).unwrap();
    let saved = Directory::new("vhost-user-hotplug-snapshot");
    let snapshot = saved.files();
    vm.call(|vm| vm.save(snapshot)).unwrap();
    vm.wait_for_snapshot();
    drop((vm, back_end));

    let _back_end = TestBackEnd::start(&path, service, FEATURES);
    let mut vm = restore_with(&saved, json!({})).unwrap();
    vm.act(Action::Resume).unwrap();
    let vm = ConfinedVm::new(vm, ThreadKind::HotplugControl);
    assert_eq!(ask(&socket, WRITE), SAME);
    remove(&vm);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    add(&vm, extra(&path), connect(&path)).unwrap();
    wait_for(&socket, LIST_DISKS, "vd");
}

#[test]
#[ignore = "needs a lab host"]
fn unsuitable_back_ends_do_not_change_a_running_vm() {
    let files = Directory::new("vhost-user-hotplug-refused");
    let silent = files.0.join("silent");
    let _listener = UnixListener::bind(&silent).unwrap();
    let (mut spec, socket) = hotplug_spec(&files);
    spec.memory.shared = true;
    let vm = start(spec);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    let started = Instant::now();
    let refused = add(&vm, extra(&silent), connect(&silent)).unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(refused.code(), ErrorCode::BackEndNotUsable, "{refused}");

    let blocking = UnixStream::connect(&silent).unwrap();
    let refused = add(&vm, extra(&silent), blocking).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::BackEndNotUsable, "{refused}");
    assert!(vm.call(|vm| vm.spec().vhost_user.is_empty()));
    assert_eq!(vm.call(|vm| vm.state()), VmState::Running);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
}

#[test]
#[ignore = "needs a lab host"]
fn private_memory_is_not_passed_to_a_back_end() {
    let files = Directory::new("vhost-user-hotplug-private");
    let path = files.0.join("disk");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let (spec, _) = hotplug_spec(&files);
    let vm = start(spec);
    let refused = add(&vm, extra(&path), connect(&path)).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::NotHotpluggable, "{refused}");
    let fix = refused.fix().unwrap();
    assert!(fix.contains("memory.shared = true"), "{fix}");
    drop(back_end);
}
