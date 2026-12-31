//! Tests of snapshots that are refused or fail.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};
use std::{env, thread};

use kiln_lab_files::lab_kernel;
use kiln_memory::RamRange;
use kiln_spec::{OnReboot, SerialOutput, VmSpec};
use kiln_trace::TraceContext;
use kiln_units::{ByteSize, GuestAddress};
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

/// The driver of the guest can unplug memory as soon as the guest runs again.
#[test]
#[ignore = "needs a lab host"]
fn a_dump_contains_the_blocks_that_were_plugged_at_the_pause() {
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    spec.serial.output = SerialOutput::None;
    spec.memory.size = ByteSize::from_mib(512);
    spec.memory.max = Some(ByteSize::from_mib(1024));
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    vm.act(Action::Pause).unwrap();
    let memory = vm.memory().unwrap().clone();
    let pluggable = memory.pluggable().unwrap();
    let block = RamRange {
        start: pluggable.range.start,
        size: pluggable.block_size,
    };
    memory.plug(block).unwrap();
    // The search for the note of the kernel, which has not booted yet, reads each used page.
    let page = ByteSize::from_kib(4);
    let first = ByteSize::from_mib(128).as_u64();
    for position in (first..first + ByteSize::from_mib(256).as_u64()).step_by(page.as_usize()) {
        memory.write(GuestAddress::new(position), &1_u8).unwrap();
    }
    let file = empty_file();
    vm.save(DumpTarget::File(file.try_clone().unwrap()))
        .unwrap();
    let outcome = loop {
        let event = vm.events().unwrap().wait(Duration::from_secs(60)).unwrap();
        if matches!(event, MachineEvent::SnapshotCaptured { .. }) {
            memory.unplug(block).unwrap();
        }
        vm.take_event(event);
        if let Some(outcome) = vm.take_snapshot_outcome() {
            break outcome;
        }
    };
    outcome.unwrap();

    // The header of the ELF file, and the physical address of each program header.
    let mut index = [0; 4096];
    file.read_exact_at(&mut index, 0).unwrap();
    let count = u16::from_le_bytes([index[56], index[57]]);
    let mut addresses = (0..usize::from(count)).map(|number| {
        let address = &index[64 + number * 56 + 24..][..8];
        u64::from_le_bytes(address.try_into().unwrap())
    });
    assert!(addresses.any(|address| address == block.start.as_u64()));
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
