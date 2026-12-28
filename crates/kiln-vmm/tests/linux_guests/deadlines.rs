//! Deadlines of VMs, and of their copies.

use std::collections::BTreeSet;
use std::io::{Read, pipe};
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;
use std::thread;
use std::time::Duration;

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_spec::{DeadlineAction, DeadlineSpec, SerialOutput, VmSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, Child, SnapshotTarget, StopReason, StreamTarget, Vm, VmState};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use serde_json::json;

use crate::confined_vm::{ConfinedVm, PATIENCE};
use crate::forks::{confine, end, no_console};
use crate::machine::spec_with_root;
use crate::migration::migrate;
use crate::overlays::start;
use crate::own_process::{fork, has_run_alone};
use crate::snapshots::{outcome, restore_with, save_paused};

/// A deadline that no test reaches.
const DISTANT: Duration = Duration::from_secs(3600);

/// A deadline that passes during a test.
const NEAR: Duration = Duration::from_millis(100);

/// Returns a deadline after this time.
fn after(time: Duration, action: DeadlineAction) -> DeadlineSpec {
    let milliseconds = u64::try_from(time.as_millis()).unwrap();
    DeadlineSpec::new(NonZeroU64::new(milliseconds).unwrap(), action)
}

/// Returns a guest that runs until its end, with this deadline.
fn endless(deadline: Option<DeadlineSpec>) -> VmSpec {
    let mut spec = spec_with_root();
    spec.memory.size = ByteSize::from_mib(128);
    spec.serial.output = SerialOutput::None;
    let script = "while true; do busybox usleep 1000; done";
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{script}\""));
    spec.lifecycle.deadline = deadline;
    spec
}

/// Waits for the deadline of a VM like its control thread, and lets it take effect.
fn wait_for_deadline(vm: &mut Vm) {
    let count = vm.passed_deadline_count();
    let limit = Timespec::try_from(PATIENCE).unwrap();
    let alarm = vm.deadline_alarm().unwrap();
    let mut files = [PollFd::from_borrowed_fd(alarm, PollFlags::IN)];
    assert_eq!(poll(&mut files, Some(&limit)).unwrap(), 1);
    vm.take_events();
    assert_eq!(vm.passed_deadline_count(), count + 1);
    // The control thread would otherwise never sleep again.
    assert!(vm.deadline_alarm().is_none());
    assert_eq!(vm.time_to_deadline(), Some(Duration::ZERO));
}

/// Checks that the VM cannot run because of its deadline.
#[track_caller]
fn assert_cannot(vm: &mut Vm, action: Action) {
    let error = vm.act(action).unwrap_err();
    assert_eq!(error.code(), ErrorCode::DeadlinePassed, "{error}");
}

/// Checks that the remaining time is in this range.
#[track_caller]
fn assert_time_left(vm: &Vm, more_than: Duration, at_most: Duration) {
    let left = vm.time_to_deadline().unwrap();
    assert!(left > more_than && left <= at_most, "{left:?}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_vm_is_paused_at_its_deadline_until_a_client_extends_it() {
    let mut vm = start(endless(Some(after(DISTANT, DeadlineAction::Pause))));
    assert_time_left(&vm, DISTANT / 2, DISTANT);
    vm.change_deadline(after(NEAR, DeadlineAction::Pause))
        .unwrap();
    wait_for_deadline(&mut vm);
    assert_eq!(vm.state(), VmState::Paused);
    assert_cannot(&mut vm, Action::Resume);
    // The deadline takes effect only once.
    vm.take_events();
    assert_eq!(vm.passed_deadline_count(), 1);

    let extended = after(DISTANT, DeadlineAction::Pause);
    vm.change_deadline(extended).unwrap();
    assert_eq!(vm.spec().lifecycle.deadline, Some(extended));
    assert_eq!(vm.state(), VmState::Paused);
    vm.act(Action::Resume).unwrap();
    assert_eq!(vm.state(), VmState::Running);

    // An invalid deadline changes nothing.
    let invalid = DeadlineSpec {
        action: None,
        ..extended
    };
    let error = vm.change_deadline(invalid).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingField, "{error}");
    assert_time_left(&vm, DISTANT / 2, DISTANT);

    vm.change_deadline(DeadlineSpec::default()).unwrap();
    assert_eq!(vm.time_to_deadline(), None);
    assert_eq!(vm.spec().lifecycle.deadline, None);
    vm.take_events();
    assert_eq!(vm.state(), VmState::Running);
}

#[test]
#[ignore = "needs a lab host"]
fn a_deadline_stops_a_vm_in_every_state() {
    for state in [VmState::Created, VmState::Running, VmState::Paused] {
        let mut vm = Vm::new(endless(None), None).unwrap();
        if state != VmState::Created {
            vm.act(Action::Start).unwrap();
        }
        if state == VmState::Paused {
            vm.act(Action::Pause).unwrap();
        }
        assert_eq!(vm.state(), state);
        vm.change_deadline(after(NEAR, DeadlineAction::Stop))
            .unwrap();
        wait_for_deadline(&mut vm);
        assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Deadline);
        assert_cannot(&mut vm, Action::Start);

        vm.change_deadline(after(DISTANT, DeadlineAction::Stop))
            .unwrap();
        vm.act(Action::Start).unwrap();
        assert_eq!(vm.state(), VmState::Running);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_cannot_start_after_its_deadline() {
    let spec = endless(Some(after(NEAR, DeadlineAction::Pause)));
    for vm in [Vm::new(spec.clone(), None), Vm::plan(spec, None)] {
        let mut vm = vm.unwrap();
        thread::sleep(NEAR);
        // The alarm has not been processed yet.
        assert_cannot(&mut vm, Action::Start);
        wait_for_deadline(&mut vm);
        assert_eq!(vm.state(), VmState::Created);
        assert_cannot(&mut vm, Action::Start);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn an_extension_after_the_deadline_does_not_hide_it() {
    let mut vm = start(endless(Some(after(NEAR, DeadlineAction::Pause))));
    thread::sleep(NEAR);
    vm.change_deadline(after(DISTANT, DeadlineAction::Pause))
        .unwrap();
    assert_eq!(vm.passed_deadline_count(), 1);
    assert_eq!(vm.state(), VmState::Paused);
    vm.act(Action::Resume).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_confined_thread_can_change_the_deadline() {
    for kind in [
        ThreadKind::Control,
        ThreadKind::HotplugControl,
        ThreadKind::ForkingControl,
    ] {
        let mut spec = endless(None);
        spec.lifecycle.hotplug = kind == ThreadKind::HotplugControl;
        spec.lifecycle.forkable = kind == ThreadKind::ForkingControl;
        let vm = ConfinedVm::new(start(spec), kind);
        for deadline in [
            after(DISTANT, DeadlineAction::Pause),
            after(DISTANT, DeadlineAction::Stop),
            DeadlineSpec::default(),
        ] {
            vm.call(move |vm| vm.change_deadline(deadline).unwrap());
        }
        vm.call(|vm| {
            vm.change_deadline(after(NEAR, DeadlineAction::Stop))
                .unwrap();
            wait_for_deadline(vm);
        });
        let reason = vm.call(|vm| vm.stop_cause().unwrap().reason);
        assert_eq!(reason, StopReason::Deadline);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_stays_paused_if_the_deadline_passes_during_its_snapshot() {
    let mut vm = start(endless(None));
    let (mut reader, writer) = pipe().unwrap();
    // The pipe holds less than the snapshot, which therefore lasts until the test reads from it.
    vm.save(SnapshotTarget::Stream(StreamTarget {
        output: OwnedFd::from(writer).into(),
        preamble: Vec::new(),
        parent: None,
        disks: BTreeSet::new(),
    }))
    .unwrap();
    vm.change_deadline(after(NEAR, DeadlineAction::Pause))
        .unwrap();
    wait_for_deadline(&mut vm);
    let reading = thread::spawn(move || reader.read_to_end(&mut Vec::new()).unwrap());
    outcome(&mut vm).unwrap();
    reading.join().unwrap();
    assert_eq!(vm.state(), VmState::Paused);
    assert_cannot(&mut vm, Action::Resume);
}

#[test]
#[ignore = "needs a lab host"]
fn the_deadline_of_a_restored_vm_counts_from_the_restore() {
    let deadline = after(DISTANT, DeadlineAction::Pause);
    let mut vm = start(endless(Some(deadline)));
    vm.change_deadline(after(NEAR, DeadlineAction::Pause))
        .unwrap();
    wait_for_deadline(&mut vm);
    // A VM can be saved after its deadline.
    let snapshot = save_paused(&mut vm, "deadline");
    drop(vm);

    let mut restored = restore_with(&snapshot, json!({})).unwrap();
    wait_for_deadline(&mut restored);
    assert_cannot(&mut restored, Action::Resume);
    drop(restored);

    let longer = json!({ "lifecycle": { "deadline": deadline } });
    let mut restored = restore_with(&snapshot, longer).unwrap();
    assert_time_left(&restored, DISTANT / 2, DISTANT);
    restored.act(Action::Resume).unwrap();
    drop(restored);

    let none = json!({ "lifecycle": { "deadline": {} } });
    let mut restored = restore_with(&snapshot, none).unwrap();
    assert_eq!(restored.time_to_deadline(), None);
    restored.act(Action::Resume).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn the_remaining_time_moves_with_a_vm() {
    let mut source = start(endless(Some(after(DISTANT, DeadlineAction::Pause))));
    // The time does not begin again at the destination.
    let passed = Duration::from_millis(500);
    thread::sleep(passed);
    let (sent, arrived) = migrate(&mut source, json!({}));
    sent.unwrap();
    let mut destination = arrived.unwrap();
    assert_eq!(destination.state(), VmState::Running);
    let at_most = DISTANT.checked_sub(passed).unwrap();
    assert_time_left(&destination, DISTANT / 2, at_most);

    let shorter = DISTANT / 4;
    let overrides = after(shorter, DeadlineAction::Pause);
    let overrides = json!({ "lifecycle": { "deadline": overrides } });
    let (sent, arrived) = migrate(&mut destination, overrides);
    sent.unwrap();
    let mut third = arrived.unwrap();
    assert_time_left(&third, shorter / 2, shorter);

    // A VM cannot escape its deadline.
    third
        .change_deadline(after(NEAR, DeadlineAction::Pause))
        .unwrap();
    wait_for_deadline(&mut third);
    let (sent, arrived) = migrate(&mut third, json!({}));
    sent.unwrap();
    let mut fourth = arrived.unwrap();
    assert_cannot(&mut fourth, Action::Resume);
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_has_a_deadline_of_its_own() {
    if has_run_alone() {
        return;
    }
    let mut spec = endless(Some(after(DISTANT, DeadlineAction::Pause)));
    spec.lifecycle.forkable = true;
    let mut vm = start(spec);
    let (end_reader, end_writer) = pipe().unwrap();
    // The confined thread cannot open files.
    let consoles = [no_console(), no_console()];
    let child = |end: OwnedFd, console| Child {
        name: "child".to_owned(),
        console: Some(console),
        on_stop: None,
        networks: Vec::new(),
        vsock: None,
        overlays: Vec::new(),
        metadata: None,
        files: vec![end],
        run: Box::new(|vm, _files| {
            let mut vm = vm.unwrap();
            assert_time_left(&vm, DISTANT / 2, DISTANT);
            vm.act(Action::Resume).unwrap();
            vm.change_deadline(after(NEAR, DeadlineAction::Stop))
                .unwrap();
            wait_for_deadline(&mut vm);
            u8::from(vm.state() != VmState::Stopped)
        }),
    };
    let children = thread::spawn(move || {
        let [first, second] = consoles;
        confine(&vm);
        let own_end = end_reader.try_clone().unwrap();
        let forked = fork(&mut vm, vec![child(own_end.into(), first)], Vec::new()).unwrap();
        assert_eq!(vm.state(), VmState::Running);
        assert_eq!(vm.passed_deadline_count(), 0);

        vm.change_deadline(after(NEAR, DeadlineAction::Pause))
            .unwrap();
        wait_for_deadline(&mut vm);
        let error = fork(&mut vm, vec![child(end_reader.into(), second)], Vec::new()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::DeadlinePassed, "{error}");
        let children = forked.children.into_iter().map(Result::unwrap);
        children.collect()
    });
    end(children.join().unwrap(), end_writer);
}
