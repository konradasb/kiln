//! Disks and network cards that are added to a running Linux guest, and removed from it.

use std::fs::{self, File};
use std::io::{Read, pipe};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kiln_block::Disk;
use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_image::ImageAccess;
use kiln_spec::{
    DiskSpec, MemoryLoad, NetworkBackend, NetworkSpec, OnReboot, SerialOutput, VmSpec, VsockSpec,
};
use kiln_vmm::{
    Action, Child, ChildNetwork, DeviceChange, DeviceKind, DiskFiles, HotplugError, OverlayFiles,
    PlugChange, Tap, Vm, VmState, new_host_network,
};
use rustix::process::getpid;

use crate::automatic_network::{HOST, Outside, wait_until_nothing_is_left};
use crate::confined_vm::{ConfinedVm, PATIENCE, wait_for};
use crate::forks::{Console, child, confine, end, uses};
use crate::machine::spec_with_root;
use crate::network_namespace::enter_with_tap;
use crate::own_process::{fork, has_run_alone};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, restore};
use crate::vsock::ask;

impl ConfinedVm {
    /// Adds a disk without an overlay.
    #[track_caller]
    pub(crate) fn add_disk(&self, id: &str, path: &Path) -> Result<(), HotplugError> {
        let file = File::options().read(true).write(true).open(path).unwrap();
        let spec = DiskSpec {
            id: Some(id.to_owned()),
            ..DiskSpec::new(path)
        };
        self.call(move |vm| vm.add_disk(spec, only_image(file)))
    }

    /// Requests the removal of a disk, and waits until the guest has released it.
    #[track_caller]
    pub(crate) fn remove_disk(&self, id: &'static str) {
        self.call(move |vm| vm.request_removal(DeviceKind::Disk, id))
            .unwrap();
        self.wait_for_disks(&["disk0"]);
    }

    /// Returns the IDs of the disks in the spec.
    pub(crate) fn disks(&self) -> Vec<String> {
        self.call(|vm| {
            let disks = vm.spec().disks.iter();
            disks.map(|disk| disk.id.clone().unwrap()).collect()
        })
    }

    /// Waits until the snapshot in progress is complete.
    #[track_caller]
    pub(crate) fn wait_for_snapshot(&self) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            match self.call(Vm::take_snapshot_outcome) {
                Some(outcome) => return drop(outcome.unwrap()),
                None => assert!(Instant::now() < deadline, "the snapshot is not written"),
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until the spec contains no network card.
    #[track_caller]
    pub(crate) fn wait_until_no_networks(&self) {
        let deadline = Instant::now() + PATIENCE;
        while !self.call(|vm| vm.spec().networks.is_empty()) {
            assert!(Instant::now() < deadline, "the card stays");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until the spec contains exactly these disks.
    #[track_caller]
    pub(crate) fn wait_for_disks(&self, expected: &[&str]) {
        let deadline = Instant::now() + PATIENCE;
        while self.disks() != expected {
            assert!(Instant::now() < deadline, "{:?}", self.disks());
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Returns the files of a disk without an overlay.
pub(crate) fn only_image(file: File) -> DiskFiles {
    DiskFiles {
        image: file.into(),
        server_directory: None,
        overlay: None,
    }
}

/// Opens the files of a disk with an overlay, which is created if it does not exist.
pub(crate) fn with_overlay(disk: &DiskSpec) -> DiskFiles {
    let path = disk.overlay.as_ref().unwrap();
    let mut options = File::options();
    let options = options.read(true).write(true).create(true).truncate(false);
    let writable = options.open(path).unwrap();
    DiskFiles {
        image: File::open(&disk.path).unwrap().into(),
        server_directory: None,
        overlay: Some(OverlayFiles {
            writable: writable.into(),
            readable: File::open(path).unwrap().into(),
        }),
    }
}

/// Returns a VM that supports hotplug and runs commands.
pub(crate) fn hotplug_spec(files: &Directory) -> (VmSpec, PathBuf) {
    let socket = files.0.join("socket");
    let mut spec = spec_with_root();
    spec.lifecycle.hotplug = true;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    (spec, socket)
}

/// Starts a VM.
pub(crate) fn start(spec: VmSpec) -> ConfinedVm {
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    ConfinedVm::new(vm, ThreadKind::HotplugControl)
}

/// Creates a disk that starts with this text.
pub(crate) fn disk_with(files: &Directory, name: &str, text: &str) -> PathBuf {
    let path = files.0.join(name);
    fs::write(&path, text).unwrap();
    let file = File::options().append(true).open(&path).unwrap();
    file.set_len(1 << 20).unwrap();
    path
}

/// Returns a command that reads the first line of a disk.
pub(crate) fn first_line(disk: &str) -> String {
    format!("busybox head -c 5 /dev/{disk}")
}

/// Lists the disks of the guest except the first one.
pub(crate) const LIST_DISKS: &str = "cd /sys/block; for disk in vd[b-z]; do echo $disk; done";

/// Ejects the second disk of the guest without a request of the host. The path of a disk contains
/// the address of its device, such as `0000:00:05.0`.
pub(crate) const EJECT: &str = "slot=$(busybox readlink -f /sys/block/vdb | \
    busybox sed 's/.*0000:00:\\(..\\)[.].*/\\1/'); echo 0 >/sys/bus/pci/slots/$((0x$slot))/power";

/// The output of [`LIST_DISKS`] without such a disk.
pub(crate) const NO_DISKS: &str = "vd[b-z]\n";

#[test]
#[ignore = "needs a lab host"]
fn a_guest_uses_a_disk_while_it_has_it() {
    let files = Directory::new("hotplug-disk");
    let (first, second) = (
        disk_with(&files, "first", "FIRST"),
        disk_with(&files, "second", "OTHER"),
    );
    let (spec, socket) = hotplug_spec(&files);
    let vm = start(spec);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    for round in 0..3 {
        vm.add_disk("extra", &first).unwrap();
        assert_eq!(vm.disks(), ["disk0", "extra"]);
        wait_for(&socket, &first_line("vdb"), "FIRST");
        ask(
            &socket,
            &format!("echo ROUND{round} | busybox dd of=/dev/vdb seek=1 conv=fsync"),
        );
        let written = fs::read(&first).unwrap();
        assert!(written[512..].starts_with(format!("ROUND{round}\n").as_bytes()));
        vm.remove_disk("extra");
        wait_for(&socket, LIST_DISKS, NO_DISKS);
    }

    // Two devices at once, with one of them removed first.
    vm.add_disk("extra", &first).unwrap();
    vm.add_disk("last", &second).unwrap();
    wait_for(&socket, LIST_DISKS, "vdb\nvdc\n");
    vm.call(|vm| {
        // A client can repeat a request.
        for _ in 0..3 {
            vm.request_removal(DeviceKind::Disk, "extra").unwrap();
        }
    });
    vm.wait_for_disks(&["disk0", "last"]);
    wait_for(&socket, "cat /sys/block/vd[b-z]/serial", "last");
    let state = vm.call(|vm| vm.state());
    assert_eq!(state, VmState::Running);
    let changes = vm.call(Vm::take_device_changes);
    let expected = |id: &str, change| DeviceChange {
        kind: DeviceKind::Disk,
        id: id.to_owned(),
        change,
    };
    let round = [
        expected("extra", PlugChange::Added),
        expected("extra", PlugChange::Removed),
    ];
    assert_eq!(changes[..6], [round.clone(), round.clone(), round].concat());
    let [added, last, removed] = &changes[6..] else {
        panic!("{changes:?}");
    };
    assert_eq!(*added, expected("extra", PlugChange::Added));
    assert_eq!(*last, expected("last", PlugChange::Added));
    assert_eq!(*removed, expected("extra", PlugChange::Removed));
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_uses_a_network_card_while_it_has_it() {
    enter_with_tap("tap0", "10.97.0.1/24");
    let files = Directory::new("hotplug-network");
    let (spec, socket) = hotplug_spec(&files);
    let vm = start(spec);
    for _ in 0..2 {
        // The confined thread cannot open the device.
        let tap = Tap::open("tap0", 1).unwrap();
        let network = ChildNetwork::Tap {
            name: "tap0".to_owned(),
            tap,
            vhost: Vec::new(),
        };
        let card = NetworkSpec {
            id: Some("extra".to_owned()),
            tap: Some("tap0".to_owned()),
            ..NetworkSpec::default()
        };
        vm.call(move |vm| vm.add_network(card, network)).unwrap();
        wait_for(&socket, "[ -e /sys/class/net/eth0 ] && echo yes", "yes");
        let ping = "busybox ip address add 10.97.0.2/24 dev eth0; busybox ip link set eth0 up; \
                    busybox ping -c 1 -w 30 10.97.0.1 >/dev/null && echo answered";
        assert!(ask(&socket, ping).starts_with("answered"));
        vm.call(|vm| vm.request_removal(DeviceKind::Network, "extra"))
            .unwrap();
        wait_for(&socket, "[ -e /sys/class/net/eth0 ] || echo no", "no");
        vm.wait_until_no_networks();
    }
}

/// The VM continues to run, so the host must remove the network without the end of a process.
#[test]
#[ignore = "needs a lab host"]
fn a_removed_network_card_leaves_nothing_on_the_host() {
    let _outside = Outside::of_new_host();
    let files = Directory::new("hotplug-automatic-network");
    let (spec, socket) = hotplug_spec(&files);
    let vm = start(spec);
    for _ in 0..2 {
        let card = NetworkSpec {
            id: Some("extra".to_owned()),
            backend: NetworkBackend::Automatic,
            ..NetworkSpec::default()
        };
        let network = ChildNetwork::Automatic(new_host_network(&card).unwrap());
        vm.call(move |vm| vm.add_network(card, network)).unwrap();
        wait_for(&socket, "[ -e /sys/class/net/eth0 ] && echo yes", "yes");
        let connect = "busybox ip address add 198.18.0.2/30 dev eth0; \
                       busybox ip link set eth0 up; \
                       busybox ip route add default via 198.18.0.1; \
                       busybox nc 10.88.0.2 5000 </dev/null";
        let output = ask(&socket, connect);
        assert!(output.contains(&format!("SEEN-AS {HOST}")), "{output}");
        vm.call(|vm| vm.request_removal(DeviceKind::Network, "extra"))
            .unwrap();
        vm.wait_until_no_networks();
        wait_until_nothing_is_left();
    }
    assert_eq!(vm.call(|vm| vm.state()), VmState::Running);
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_can_eject_a_device_itself() {
    let files = Directory::new("hotplug-eject");
    let disk = disk_with(&files, "disk", "FIRST");
    let (spec, socket) = hotplug_spec(&files);
    let vm = start(spec);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    vm.add_disk("extra", &disk).unwrap();
    wait_for(&socket, &first_line("vdb"), "FIRST");
    let output = ask(&socket, EJECT);
    assert_eq!(output, "\nexit 0\n");
    vm.wait_for_disks(&["disk0"]);
    // The host can use the file for the next disk.
    vm.add_disk("extra", &disk).unwrap();
    wait_for(&socket, &first_line("vdb"), "FIRST");

    // The entropy device cannot be removed, so the VM keeps it. The root disk can.
    let both = "for slot in 3 1; do echo 0 >/sys/bus/pci/slots/$slot/power; done; echo done";
    assert!(ask(&socket, both).starts_with("done"));
    vm.wait_for_disks(&["extra"]);
    assert_eq!(vm.call(|vm| vm.state()), VmState::Running);
}

#[test]
#[ignore = "needs a lab host"]
fn a_reboot_completes_a_removal() {
    let files = Directory::new("hotplug-reboot");
    let (leaving, staying) = (
        disk_with(&files, "leaving", "FIRST"),
        disk_with(&files, "staying", "OTHER"),
    );
    let (mut spec, socket) = hotplug_spec(&files);
    spec.lifecycle.on_reboot = OnReboot::Restart;
    let vm = start(spec);
    // Without its driver for ACPI events, the guest does not react to any event.
    let unbind = "echo ACPI0013:00 >/sys/bus/platform/drivers/acpi-ged/unbind";
    assert_eq!(ask(&socket, unbind), "\nexit 0\n");
    vm.add_disk("leaving", &leaving).unwrap();
    vm.add_disk("staying", &staying).unwrap();
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    vm.call(|vm| vm.request_removal(DeviceKind::Disk, "leaving"))
        .unwrap();
    assert_eq!(vm.disks(), ["disk0", "leaving", "staying"]);
    ask(&socket, "busybox reboot -f");
    let deadline = Instant::now() + PATIENCE;
    while vm.call(|vm| vm.reboot_count()) == 0 {
        assert!(Instant::now() < deadline, "the guest does not reboot");
    }
    assert_eq!(vm.disks(), ["disk0", "staying"]);
    wait_for(&socket, LIST_DISKS, "vdb\n\nexit");
    wait_for(&socket, &first_line("vdb"), "OTHER");

    // The same applies to a stop.
    vm.call(|vm| vm.request_removal(DeviceKind::Disk, "staying"))
        .unwrap();
    vm.call(|vm| {
        vm.kill();
        vm.act(Action::Start).unwrap();
    });
    assert_eq!(vm.disks(), ["disk0"]);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
}

#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_contains_devices_and_their_events() {
    let files = Directory::new("hotplug-saved");
    let base = disk_with(&files, "base", "FIRST");
    let (mut spec, socket) = hotplug_spec(&files);
    spec.memory.track_changes = true;
    let vm = start(spec);
    wait_for(&socket, LIST_DISKS, NO_DISKS);

    // The guest is notified of the disk only after the restore.
    let overlay = ScratchFile::new("hotplug-overlay");
    let disk = DiskSpec {
        id: Some("extra".to_owned()),
        overlay: Some(overlay.path().to_owned()),
        ..DiskSpec::new(&base)
    };
    let opened = with_overlay(&disk);
    vm.call(|vm| vm.act(Action::Pause)).unwrap();
    let added = disk.clone();
    vm.call(move |vm| vm.add_disk(added, opened)).unwrap();
    let saved = Directory::new("hotplug-snapshot");
    let snapshot = saved.files();
    vm.call(|vm| {
        vm.save(snapshot).unwrap();
        let refused = vm.request_removal(DeviceKind::Disk, "extra").unwrap_err();
        assert_eq!(refused.code(), ErrorCode::SnapshotInProgress);
    });
    vm.wait_for_snapshot();
    drop(vm);

    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    let vm = ConfinedVm::new(vm, ThreadKind::HotplugControl);
    wait_for(&socket, &first_line("vdb"), "FIRST");
    let write = "echo WRITTEN | busybox dd of=/dev/vdb conv=notrunc; echo done";
    ask(&socket, write);
    vm.remove_disk("extra");
    // The overlay has all writes, and the base has none.
    let content = Disk::open(&base, ImageAccess::ReadOnly, "extra").unwrap();
    drop(content);
    assert!(fs::read(&base).unwrap().starts_with(b"FIRST"));
    let written = fs::read(overlay.path()).unwrap();
    let is_there = written.windows(7).any(|bytes| bytes == b"WRITTEN");
    assert!(is_there, "the overlay lacks the last write");

    // A disk can return with its earlier overlay.
    let opened = with_overlay(&disk);
    vm.call(move |vm| vm.add_disk(disk, opened)).unwrap();
    wait_for(&socket, "busybox grep -c WRITTEN /dev/vdb", "1\n");
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_can_release_the_devices_of_its_parent() {
    if has_run_alone() {
        return;
    }
    let files = Directory::new("hotplug-forked");
    let disk = disk_with(&files, "disk", "FIRST");
    let mut spec = spec_with_root();
    spec.lifecycle.hotplug = true;
    spec.lifecycle.forkable = true;
    let report = "while true; do echo DISK $(busybox head -c 5 /dev/vdb 2>&1); \
                  busybox usleep 20000; done";
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{report}\""));
    let (mut console, output) = Console::new();
    let (mut of_child, child_output) = Console::new();
    let mut vm = Vm::new(spec, Some(output)).unwrap();
    vm.act(Action::Start).unwrap();
    assert_ne!(console.after("DISK "), "FIRST");

    let (end_reader, end_writer) = pipe().unwrap();
    let file = File::open(&disk).unwrap();
    let (children, vm) = thread::spawn(move || {
        confine(&vm);
        let spec = DiskSpec {
            id: Some("extra".to_owned()),
            read_only: true,
            ..DiskSpec::new(&disk)
        };
        vm.add_disk(spec, only_image(file)).unwrap();
        while console.after("DISK ") != "FIRST" {}
        let child = Child {
            run: Box::new(|vm, mut files| {
                let mut vm = vm.unwrap();
                vm.act(Action::Resume).unwrap();
                vm.request_removal(DeviceKind::Disk, "extra").unwrap();
                // The parent closes the pipe after the disk has disappeared in the guest, which
                // ejects it a moment later. This thread is not allowed to sleep.
                let mut end = File::from(files.pop().unwrap());
                let _ = end.read(&mut [0]);
                let deadline = Instant::now() + PATIENCE;
                while vm.spec().disks.len() != 1 && Instant::now() < deadline {
                    vm.take_events();
                }
                u8::from(vm.spec().disks.len() != 1)
            }),
            ..child("child", child_output, end_reader.into())
        };
        let forked = fork(&mut vm, vec![child], Vec::new()).unwrap();
        // The parent keeps its disk.
        for _ in 0..5 {
            assert_eq!(console.after("DISK "), "FIRST");
        }
        (forked.children, vm)
    })
    .join()
    .unwrap();
    while of_child.after("DISK ") == "FIRST" {}
    assert_eq!(vm.spec().disks.len(), 2);
    // Both disks have an io_uring instance, which a worker also has open.
    assert_eq!(uses(getpid(), "io_uring").0, 4);
    let children = children.into_iter().map(Result::unwrap).collect();
    end(children, end_writer);
}

#[test]
#[ignore = "needs a lab host"]
fn invalid_changes_have_no_effect() {
    let files = Directory::new("hotplug-refused");
    let disk = disk_with(&files, "disk", "FIRST");
    let (spec, socket) = hotplug_spec(&files);
    let mut fixed = spec.clone();
    fixed.lifecycle.hotplug = false;
    let vm = start(fixed);
    let refused = vm.add_disk("extra", &disk).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::NotHotpluggable);
    drop(vm);

    let mut vm = Vm::new(spec, None).unwrap();
    // The confined thread cannot start the threads of vCPUs.
    vm.prepare_to_run().unwrap();
    let vm = ConfinedVm::new(vm, ThreadKind::HotplugControl);
    let refused = vm.add_disk("extra", &disk).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::StateNotAllowed);
    vm.call(|vm| vm.act(Action::Start)).unwrap();
    // Linux names disks in the order of their probes, so a disk that is added during the boot can
    // take the name of the root disk.
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    let refused = vm.add_disk("disk0", &disk).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::DeviceExists);
    // The VM uses the file, and the thread must not wait for it.
    vm.add_disk("extra", &disk).unwrap();
    let refused = vm.add_disk("again", &disk).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::DiskInUse);
    vm.remove_disk("extra");
    let refused = vm
        .call(|vm| vm.request_removal(DeviceKind::Disk, "extra"))
        .unwrap_err();
    assert_eq!(refused.code(), ErrorCode::DeviceNotFound);
    assert!(refused.to_string().ends_with("it has `disk0`"));

    // All slots of the bus.
    let mut count = 0;
    let refused = loop {
        let disk = disk_with(&files, &format!("disk{count}"), "FIRST");
        match vm.add_disk(&format!("extra{count}"), &disk) {
            Ok(()) => count += 1,
            Err(refused) => break refused,
        }
    };
    assert_eq!(refused.code(), ErrorCode::InvalidValue, "{refused}");
    // The other slots have the root disk, the vsock device and the entropy device.
    assert_eq!(count, 28);
    assert_eq!(vm.disks().len(), 29);
    let count = "cd /sys/block; echo vd* | busybox wc -w";
    wait_for(&socket, count, "29\n");
}
