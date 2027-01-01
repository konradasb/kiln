//! A test with a guest of a Mac that has not really slept.

use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use kiln_lab_files::{lab_kernel, lab_root_disk};
use kiln_spec::{DiskSpec, SerialOutput, VmSpec};

use super::*;
use crate::{Action, VmState};

/// The guest prints its uptime in hundredths of a second, without an end.
const SCRIPT: &str = "busybox mount -t proc none /proc; \
    while :; do read up idle < /proc/uptime; echo up $up; busybox usleep 100000; done";

/// Returns the last uptime that the guest has printed.
fn uptime(console: &str) -> Option<f64> {
    let (complete, _) = console.rsplit_once('\n')?;
    let (_, last) = complete.rsplit_once("\nup ")?;
    last.trim().parse().ok()
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn the_counter_of_a_guest_advances_after_a_sleep_of_the_host() {
    let console = env::temp_dir().join(format!("kiln-host-sleep-{}", process::id()));
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    spec.boot.extra_arguments = Some(format!("root=/dev/vda ro init=/bin/sh -- -c \"{SCRIPT}\""));
    spec.serial.output = SerialOutput::File;
    spec.serial.path = Some(console.clone());
    spec.disks.push(DiskSpec {
        read_only: true,
        ..DiskSpec::new(lab_root_disk())
    });
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    assert!(vm.wake_alarm().is_some());
    let started = Instant::now();
    let current = || fs::read_to_string(&console).unwrap();
    while uptime(&current()).is_none() {
        assert!(started.elapsed() < Duration::from_secs(30), "{}", current());
        thread::sleep(Duration::from_millis(10));
    }
    // The advance is the length of a short sleep, and limited for a long one.
    for (slept, expected) in [(6, 6.0), (3600, 10.0)] {
        let before = uptime(&current()).unwrap();
        let begin = Instant::now();
        vm.parts_mut()
            .unwrap()
            .simulate_sleep(Duration::from_secs(slept));
        vm.take_events();
        assert_eq!(vm.state(), VmState::Running);
        thread::sleep(Duration::from_secs(1));
        // A second call has no effect.
        vm.take_events();
        thread::sleep(Duration::from_secs(1));
        let advance = uptime(&current()).unwrap() - before - begin.elapsed().as_secs_f64();
        assert!(
            (advance - expected).abs() < 0.5,
            "{advance} s after {slept} s"
        );
    }
    fs::remove_file(&console).unwrap();
}
