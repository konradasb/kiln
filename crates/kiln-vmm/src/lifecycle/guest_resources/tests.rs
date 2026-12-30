//! A test of a machine that fails during a resize.

use kiln_lab_files::lab_kernel;
use kiln_spec::{SerialOutput, VmSpec};

use super::*;
use crate::{Action, VmState};

#[test]
#[ignore = "needs a lab host"]
fn a_resize_fails_if_it_ends_the_vm() {
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    spec.serial.output = SerialOutput::None;
    spec.cpu.count = 1;
    spec.cpu.max = Some(2);
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let Phase::Running(machine) = &mut vm.phase else {
        unreachable!("the VM is running");
    };
    machine.end_vcpu_threads();
    let error = vm.resize(NewSizes {
        vcpus: Some(2),
        ..NewSizes::default()
    });
    let error = error.unwrap_err();
    assert!(matches!(error, GuestResourceError::MachineGone), "{error}");
    assert_eq!(vm.state(), VmState::Stopped);
}
