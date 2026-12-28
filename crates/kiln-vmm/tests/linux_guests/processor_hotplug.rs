//! vCPUs that a running Linux guest receives and releases.

use std::io::pipe;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kiln_confinement::ThreadKind;
use kiln_spec::{MemoryLoad, OnReboot, SerialOutput, VmSpec, VsockSpec};
use kiln_vmm::{Action, GuestResourceError, NewSizes, Vm};

use crate::confined_vm::{ConfinedVm, PATIENCE, wait_for};
use crate::forks::{Console, child, confine, end};
use crate::machine::spec_with_root;
use crate::own_process::{fork, has_run_alone};
use crate::snapshots::{Directory, outcome, restore};
use crate::vsock::ask;

/// Prints the CPUs that the guest uses.
const ONLINE: &str = "cat /sys/devices/system/cpu/online";

/// Prints the CPUs that the guest has.
const PRESENT: &str = "cat /sys/devices/system/cpu/present";

/// Returns a guest with `count` of `max` vCPUs that runs commands.
fn resizable_spec(files: &Directory, count: u32, max: u32) -> (VmSpec, PathBuf) {
    let socket = files.0.join("socket");
    let mut spec = spec_with_root();
    spec.cpu.count = count;
    spec.cpu.max = Some(max);
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    (spec, socket)
}

/// Starts a VM.
fn start(spec: VmSpec) -> ConfinedVm {
    let mut vm = Vm::new(spec, None).unwrap();
    vm.prepare_to_run().unwrap();
    vm.act(Action::Start).unwrap();
    ConfinedVm::new(vm, ThreadKind::Control)
}

/// Requests a number of vCPUs.
fn request(vm: &mut Vm, count: u32) -> Result<(), GuestResourceError> {
    vm.resize(NewSizes {
        vcpus: Some(count),
        ..NewSizes::default()
    })
}

impl ConfinedVm {
    /// Waits until the guest may use only this many vCPUs.
    #[track_caller]
    fn wait_for_vcpus(&self, count: u32) {
        let deadline = Instant::now() + PATIENCE;
        while self.call(|vm| vm.vcpu_count()) != count {
            assert!(Instant::now() < deadline, "the guest keeps its vCPUs");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(self.call(Vm::take_resized_vcpus), Some(count));
        assert_eq!(self.call(Vm::take_resized_vcpus), None);
    }

    /// Increases the number of vCPUs, and brings the new ones online.
    #[track_caller]
    fn grow(&self, socket: &Path, count: u32) {
        self.call(move |vm| request(vm, count)).unwrap();
        self.wait_for_vcpus(count);
        wait_for(socket, PRESENT, &format!("0-{}\n", count - 1));
        let online = "for file in /sys/devices/system/cpu/cpu*/online; do echo 1 >$file; done";
        assert_eq!(ask(socket, online), "\nexit 0\n");
        assert!(ask(socket, ONLINE).starts_with(&format!("0-{}\n", count - 1)));
    }

    /// Reduces the number of vCPUs, and waits until the guest has released the others.
    #[track_caller]
    fn shrink(&self, socket: &Path, count: u32) {
        self.call(move |vm| request(vm, count)).unwrap();
        self.wait_for_vcpus(count);
        let expected = match count {
            1 => "0\n".to_owned(),
            _ => format!("0-{}\n", count - 1),
        };
        wait_for(socket, PRESENT, &expected);
        assert!(ask(socket, ONLINE).starts_with(&expected));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_receives_and_releases_vcpus() {
    let files = Directory::new("vcpu-hotplug");
    let (spec, socket) = resizable_spec(&files, 2, 4);
    let vm = start(spec);
    wait_for(&socket, ONLINE, "0-1\n");
    for _ in 0..3 {
        vm.grow(&socket, 4);
        // Also removes a vCPU of the boot.
        vm.shrink(&socket, 1);
        vm.grow(&socket, 3);
        vm.shrink(&socket, 2);
    }
    let log = ask(&socket, "busybox dmesg");
    assert!(
        !log.contains("] WARNING:") && !log.contains("BUG:"),
        "{log}"
    );
    vm.call(|vm| {
        assert!(request(vm, 5).is_err());
        assert!(request(vm, 0).is_err());
        assert_eq!((vm.vcpu_count(), vm.spec().cpu.count), (2, 2));
    });
}

#[test]
#[ignore = "needs a lab host"]
fn a_reboot_keeps_the_number_of_vcpus() {
    let files = Directory::new("vcpu-hotplug-reboot");
    let (mut spec, socket) = resizable_spec(&files, 1, 4);
    spec.lifecycle.on_reboot = OnReboot::Restart;
    let vm = start(spec);
    wait_for(&socket, ONLINE, "0\n");
    vm.grow(&socket, 3);
    for count in [3, 2] {
        // The guest has no time for a removal before the second reboot.
        vm.call(move |vm| {
            request(vm, count).unwrap();
            assert_eq!(vm.vcpu_count(), 3);
        });
        let reboots = vm.call(|vm| vm.reboot_count());
        ask(&socket, "busybox reboot -f &");
        let deadline = Instant::now() + PATIENCE;
        while vm.call(|vm| vm.reboot_count()) == reboots {
            assert!(Instant::now() < deadline, "the guest does not reboot");
        }
        wait_for(&socket, ONLINE, &format!("0-{}\n", count - 1));
        vm.wait_for_vcpus(count);
    }
    vm.grow(&socket, 4);
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_keeps_its_vcpus_and_requests() {
    let files = Directory::new("vcpu-hotplug-restore");
    let (spec, socket) = resizable_spec(&files, 1, 4);
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    wait_for(&socket, ONLINE, "0\n");
    request(&mut vm, 3).unwrap();
    wait_for(&socket, PRESENT, "0-2\n");
    ask(&socket, "echo 1 >/sys/devices/system/cpu/cpu1/online");
    vm.act(Action::Pause).unwrap();
    // The guest detects this request only after the restore.
    request(&mut vm, 2).unwrap();
    assert_eq!(vm.vcpu_count(), 3);
    let saved = Directory::new("vcpu-hotplug-snapshot");
    vm.save(saved.files()).unwrap();
    outcome(&mut vm).unwrap();
    vm.kill();
    drop(vm);
    let mut vm = restore(&saved, MemoryLoad::Eager);
    vm.act(Action::Resume).unwrap();
    let vm = ConfinedVm::new(vm, ThreadKind::Control);
    wait_for(&socket, PRESENT, "0-1\n");
    assert!(ask(&socket, ONLINE).starts_with("0-1\n"));
    assert_eq!(vm.call(|vm| vm.vcpu_count()), 2);
    vm.grow(&socket, 4);
    vm.shrink(&socket, 1);
}

/// A vCPU can be in the middle of an access to the hotplug registers during a pause.
#[test]
#[ignore = "needs a lab host"]
fn pauses_do_not_disturb_changes_of_the_vcpus() {
    let files = Directory::new("vcpu-hotplug-pause");
    let (spec, socket) = resizable_spec(&files, 1, 4);
    let vm = start(spec);
    wait_for(&socket, ONLINE, "0\n");
    for round in 0..60 {
        vm.call(move |vm| {
            request(vm, [4, 1, 3][round % 3]).unwrap();
            for _ in 0..5 {
                vm.act(Action::Pause).unwrap();
                vm.act(Action::Resume).unwrap();
            }
        });
        thread::sleep(Duration::from_millis(5));
    }
    vm.call(|vm| request(vm, 1)).unwrap();
    vm.wait_for_vcpus(1);
    vm.grow(&socket, 4);
    vm.shrink(&socket, 2);
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_changes_its_vcpus_independently() {
    /// Prints the CPUs of the guest repeatedly.
    const PRINT: &str = "busybox mount -t sysfs none /sys; while true; do \
                         echo PRESENT $(cat /sys/devices/system/cpu/present); \
                         busybox usleep 10000; done";
    if has_run_alone() {
        return;
    }
    let (mut console, files) = Console::new();
    let (mut child_console, child_files) = Console::new();
    let mut spec = spec_with_root();
    (spec.cpu.count, spec.cpu.max) = (1, Some(4));
    spec.lifecycle.forkable = true;
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{PRINT}\""));
    let mut vm = Vm::new(spec, Some(files)).unwrap();
    vm.act(Action::Start).unwrap();
    assert_eq!(console.after("PRESENT "), "0");
    request(&mut vm, 2).unwrap();
    while console.after("PRESENT ") != "0-1" {}

    let (end_reader, end_writer) = pipe().unwrap();
    let (children, vm) = thread::spawn(move || {
        let mut child = child("child", child_files, end_reader.into());
        let run = child.run;
        child.run = Box::new(|vm, files| {
            let mut vm = vm.unwrap();
            request(&mut vm, 4).unwrap();
            run(Ok(vm), files)
        });
        confine(&vm);
        let forked = fork(&mut vm, vec![child], Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    })
    .join()
    .unwrap();
    while child_console.after("PRESENT ") != "0-3" {}
    for _ in 0..10 {
        assert_eq!(console.after("PRESENT "), "0-1");
    }
    assert_eq!(vm.vcpu_count(), 2);
    drop(vm);
    end(children, end_writer);
}
