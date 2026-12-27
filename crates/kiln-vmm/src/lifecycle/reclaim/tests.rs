//! A test with a long delay between the hints of the guest and the discard.

use std::time::Instant;
use std::{env, fs, process, thread};

use kiln_lab_files::{lab_kernel, lab_root_disk};

use kiln_spec::{BalloonSpec, DiskSpec, SerialOutput, VmSpec};

use super::*;
use crate::{Action, VmState};

/// Two processes copy a file in memory, and compare the copies with the original. This uses nearly
/// all of the memory, so the guest needs the memory that it has reported as free. Large blocks are
/// then rarely free, so the guest deletes the file and idles at the end. The last hints therefore
/// always lead to a discard.
const PRESSURE: &str = "busybox mount -t tmpfs -o size=90% none /tmp; \
    busybox dd if=/dev/urandom of=/tmp/file bs=1M count=20 2>/dev/null; \
    work() { for i in 0 1 2 3 4 5 6 7 8 9; do \
    busybox cp /tmp/file /tmp/$1 || echo no room; \
    busybox cmp /tmp/file /tmp/$1 || echo lost $i; busybox rm /tmp/$1; \
    busybox usleep 50000; done; }; \
    work one & work two; wait; busybox rm /tmp/file; busybox usleep 1500000; echo all done; busybox stty sane";

/// Linux can write to a page after it has reported this page as free. The delay of this test gives
/// the guest much time for such writes before the host discards the memory.
#[test]
#[ignore = "needs a lab host"]
fn writes_after_a_hint_are_preserved() {
    let console = env::temp_dir().join(format!("kiln-hints-{}", process::id()));
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    spec.boot.arguments = Some(format!(
        "console=ttyS0 reboot=k panic=-1 root=/dev/vda ro init=/bin/sh -- -c \"{PRESSURE}\""
    ));
    spec.cpu.count = 2;
    spec.memory.size = ByteSize::from_mib(144);
    spec.balloon = Some(BalloonSpec::default());
    spec.serial.output = SerialOutput::File;
    spec.serial.path = Some(console.clone());
    spec.disks.push(DiskSpec {
        read_only: true,
        ..DiskSpec::new(lab_root_disk())
    });
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    // Continuous runs would delay the boot by minutes under nested virtualization.
    let started = Instant::now();
    while !fs::read_to_string(&console).is_ok_and(|text| text.contains("Run /bin/sh")) {
        assert!(started.elapsed() < Duration::from_secs(60));
        thread::sleep(Duration::from_millis(10));
    }
    let mut discarded = Vec::new();
    while vm.state() == VmState::Running && started.elapsed() < Duration::from_secs(240) {
        let Phase::Running(machine) = &mut vm.phase else {
            break;
        };
        let hinted = machine.hint_free_memory(TIMEOUT).unwrap();
        thread::sleep(Duration::from_millis(50));
        discarded.extend(vm.discard(hinted).ok());
        if let Some(parts) = vm.parts() {
            parts.end_hinting();
        }
        // The driver returns the reported pages to Linux only if it detects the end of the hinting
        // before the next start. The guest also needs time to fault its pages in again. This takes
        // longer under nested virtualization, so the interval increases.
        thread::sleep(Duration::from_millis(50) + started.elapsed() / 50);
        vm.take_events();
    }
    let printed = fs::read_to_string(&console).unwrap();
    fs::remove_file(&console).unwrap();
    println!(
        "{} runs, up to {:?}",
        discarded.len(),
        discarded.iter().max()
    );
    assert!(printed.contains("\nall done"), "{printed}");
    assert!(!printed.contains("\nno room"), "{printed}");
    assert!(!printed.contains("\nlost"), "{printed}");
    assert!(discarded.iter().any(|size| *size > ByteSize::ZERO));
}
