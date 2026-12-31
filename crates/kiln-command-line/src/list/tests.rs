//! Tests of the output formats of a list.

use kiln_api::{HostProcess, Stop, StopReason, VmState};
use kiln_spec::{CpuSpec, VmSpec};
use rustix::process::Pid;
use std::collections::BTreeMap;

use super::*;

#[test]
fn the_columns_of_a_table_are_aligned() {
    let vm = |name: &str, state, stop, panicked| Vm {
        name: name.to_owned(),
        state,
        stop,
        panicked,
        memory: None,
        cpu: None,
        deadline: None,
        process: HostProcess { id: 1234 },
        addresses: BTreeMap::new(),
        disks: BTreeMap::new(),
        lost_writes: BTreeMap::new(),
        spec: VmSpec {
            cpu: CpuSpec {
                count: 2,
                ..CpuSpec::default()
            },
            ..VmSpec::default()
        },
    };
    let stop = Stop {
        reason: StopReason::Rebooted,
        problem: None,
        exit_code: None,
    };
    let exit = Stop {
        reason: StopReason::PoweredOff,
        problem: None,
        exit_code: Some(3),
    };
    let vms = [
        vm("database", VmState::Stopped, Some(stop), false),
        vm("job", VmState::Stopped, Some(exit), false),
        vm("w\nb", VmState::Running, None, false),
        vm("worker", VmState::Running, None, true),
    ];
    let waiting = WaitingProcess {
        name: "mail".to_owned(),
        id: Pid::from_raw(4321).unwrap(),
    };
    let mut output = Vec::new();
    write_table(&mut output, &vms, &[waiting]).unwrap();
    let expected = "\
NAME      STATE                  VCPUS  MEMORY  PROCESS
database  stopped (rebooted)     2      512MiB  -
job       stopped (exit code 3)  2      512MiB  -
w\\nb      running                2      512MiB  1234
worker    running (panicked)     2      512MiB  1234
mail      waiting                -      -       4321
";
    assert_eq!(String::from_utf8(output).unwrap(), expected);
}
