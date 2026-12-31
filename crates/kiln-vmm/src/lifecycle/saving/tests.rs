//! Tests of snapshots that are refused or fail.

use std::collections::BTreeMap;
use std::fs::File;
use std::time::{Duration, Instant};
use std::{env, thread};

use kiln_lab_files::lab_kernel;
use kiln_spec::{OnReboot, SerialOutput, VmSpec};
use kiln_trace::TraceContext;
use rustix::fs::{MemfdFlags, memfd_create};
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule,
};

use super::*;
use crate::{DumpTarget, IncrementalFiles, MachineEvent, SnapshotFiles, VmState};

/// The request `KVM_GET_DIRTY_LOG`.
const KVM_GET_DIRTY_LOG: u64 = 0x4010_ae42;

/// Returns an empty file in memory.
fn empty_file() -> File {
    memfd_create(c"snapshot", MemfdFlags::CLOEXEC)
        .unwrap()
        .into()
}

/// Requests a crash dump as a part of this trace.
fn dump(vm: &mut Vm, trace: Option<TraceContext>) -> Result<(), SnapshotError> {
    let _entered = enter(trace);
    vm.save(DumpTarget::File(empty_file()))
}

/// Makes all requests for the log of written pages fail in this thread.
fn forbid_dirty_log() {
    let is_request = SeccompCondition::new(
        1,
        SeccompCmpArgLen::Dword,
        SeccompCmpOp::Eq,
        KVM_GET_DIRTY_LOG,
    );
    let rule = SeccompRule::new(vec![is_request.unwrap()]).unwrap();
    let filter = SeccompFilter::new(
        BTreeMap::from([(libc::SYS_ioctl, vec![rule])]),
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EIO.cast_unsigned()),
        env::consts::ARCH.try_into().unwrap(),
    );
    let program: BpfProgram = filter.unwrap().try_into().unwrap();
    seccompiler::apply_filter(&program).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_refused_snapshot_does_not_change_the_trace_of_the_current_one() {
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    spec.serial.output = SerialOutput::None;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let [first, second] = ["1", "2"].map(|digit| {
        let (trace, span) = (digit.repeat(32), digit.repeat(16));
        let trace = TraceContext::parse(&format!("00-{trace}-{span}-01"));
        assert!(trace.is_some());
        trace
    });
    dump(&mut vm, first).unwrap();
    let error = dump(&mut vm, second).unwrap_err();
    assert!(matches!(error, SnapshotError::InProgress), "{error}");
    assert_eq!(vm.snapshot_trace, first);
}

/// Without the end of the log, the guest would remain slow, although no snapshot uses the log.
#[test]
#[ignore = "needs a lab host"]
fn the_log_of_writes_ends_after_a_failure_to_read_it() {
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    spec.serial.output = SerialOutput::None;
    spec.memory.track_changes = true;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let files = |incremental| SnapshotFiles {
        state: empty_file(),
        memory: empty_file(),
        incremental,
        disks: BTreeMap::new(),
    };
    vm.save(files(None)).unwrap();
    let started = Instant::now();
    let saved = loop {
        vm.take_events();
        if let Some(outcome) = vm.take_snapshot_outcome() {
            break outcome.unwrap();
        }
        assert!(started.elapsed().as_secs() < 60);
        thread::yield_now();
    };
    let Saved::Snapshot(description) = saved else {
        unreachable!("{saved:?}");
    };
    assert!(vm.parts().unwrap().has_write_log());

    let next = files(Some(IncrementalFiles {
        parent: description.id,
        changed_pages: empty_file(),
    }));
    let vm = thread::spawn(move || {
        forbid_dirty_log();
        vm.save(next).unwrap_err();
        vm
    });
    let vm = vm.join().unwrap();
    assert_eq!(vm.state(), VmState::Running);
    assert!(!vm.parts().unwrap().has_write_log());
}

/// The changes since the cancelled snapshot are useless, and there is no earlier snapshot.
#[test]
#[ignore = "needs a lab host"]
fn the_log_of_writes_ends_with_the_cancellation_of_the_first_snapshot() {
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    spec.serial.output = SerialOutput::None;
    spec.memory.track_changes = true;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    vm.save(SnapshotFiles {
        state: empty_file(),
        memory: empty_file(),
        incremental: None,
        disks: BTreeMap::new(),
    })
    .unwrap();
    // The guest continues before the snapshot is complete.
    while !matches!(
        vm.unfinished_snapshot,
        Some(UnfinishedSnapshot::Disks { .. })
    ) {
        let event = vm.events().unwrap().wait(Duration::from_secs(60)).unwrap();
        vm.take_event(event);
    }
    assert!(vm.parts().unwrap().has_write_log());

    vm.cancel_snapshot();
    assert_eq!(vm.state(), VmState::Running);
    assert!(!vm.parts().unwrap().has_write_log());
}

/// The event arrives after the last copy pass, and before the pause for the rest of the memory.
#[test]
#[ignore = "needs a lab host"]
fn a_guest_that_ends_immediately_before_the_pause_interrupts_the_snapshot() {
    for (event, state, reboot_count) in [
        (MachineEvent::Reset, VmState::Running, 1),
        (MachineEvent::PowerOff, VmState::Stopped, 0),
    ] {
        let mut spec = VmSpec::default();
        spec.boot.kernel = Some(lab_kernel());
        spec.serial.output = SerialOutput::None;
        spec.lifecycle.on_reboot = OnReboot::Restart;
        let mut vm = Vm::new(spec, None).unwrap();
        vm.act(Action::Start).unwrap();
        vm.save(SnapshotFiles {
            state: empty_file(),
            memory: empty_file(),
            incremental: None,
            disks: BTreeMap::new(),
        })
        .unwrap();
        while !matches!(
            vm.events().unwrap().wait(Duration::from_secs(60)).unwrap(),
            MachineEvent::MemoryCopied { .. }
        ) {}
        let Some(UnfinishedSnapshot::Memory(live_copy)) = vm.unfinished_snapshot.take() else {
            unreachable!("the memory is being copied");
        };
        vm.parts().unwrap().send_event(event);
        let target = Arc::clone(live_copy.target());
        let error = vm.halt_and_save(target, Some(live_copy)).unwrap_err();
        assert!(matches!(error, SnapshotError::Interrupted), "{error}");
        assert_eq!(vm.state(), state);
        assert_eq!(vm.reboot_count(), reboot_count);
    }
}
