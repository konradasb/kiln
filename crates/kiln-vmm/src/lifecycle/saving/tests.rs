//! Tests of snapshots that are refused.

use std::fs::File;

use kiln_lab_files::lab_kernel;
use kiln_spec::{SerialOutput, VmSpec};
use kiln_trace::TraceContext;
use rustix::fs::{MemfdFlags, memfd_create};

use super::*;
use crate::DumpTarget;

/// Requests a crash dump as a part of this trace.
fn dump(vm: &mut Vm, trace: Option<TraceContext>) -> Result<(), SnapshotError> {
    let _entered = enter(trace);
    let file = memfd_create(c"dump", MemfdFlags::CLOEXEC).unwrap();
    vm.save(DumpTarget::File(File::from(file)))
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
