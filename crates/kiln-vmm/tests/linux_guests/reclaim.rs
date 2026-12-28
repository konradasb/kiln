//! The immediate reclaim of free guest memory.

use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_spec::{BalloonSpec, MemoryLoad, VmSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, SavedVm, Vm};

use crate::balloon::{fill, size_on_disk, spec_with_balloon};
use crate::incremental::{id, save};
use crate::lazy_restore::DEADLINE;
use crate::overlays::start;
use crate::snapshots::{Directory, save_paused};
use crate::vsock::ask;

/// Copies a file in memory repeatedly in each of two processes, and compares the copies. The guest
/// has only little more memory than required, so it reuses hinted pages immediately.
const PRESSURE: &str = "busybox mount -o remount,size=90% /tmp || echo no room; \
    busybox dd if=/dev/urandom of=/tmp/file bs=1M count=20 2>/dev/null; \
    work() { i=0; while [ ! -e /tmp/enough ]; do i=$((i + 1)); \
    busybox cp /tmp/file /tmp/$1 || echo no room; busybox cmp /tmp/file /tmp/$1 || echo LOST $i; \
    busybox rm /tmp/$1; busybox usleep 50000; done; echo rounds $i; }; \
    work one & work two; wait";

/// Returns a balloon without free page reporting.
pub(crate) fn silent_balloon() -> BalloonSpec {
    BalloonSpec {
        free_page_reporting: false,
        ..BalloonSpec::default()
    }
}

/// Reclaims memory, and prints the elapsed time.
#[track_caller]
fn reclaim(vm: &mut Vm) -> ByteSize {
    let started = Instant::now();
    let size = vm.reclaim_free_memory().unwrap();
    println!("reclaimed {size} in {:?}", started.elapsed());
    size
}

/// Returns the size of the memory in a snapshot of the VM.
fn used(vm: &mut Vm, name: &str) -> ByteSize {
    vm.act(Action::Pause).unwrap();
    let used = size_on_disk(&save_paused(vm, name));
    vm.act(Action::Resume).unwrap();
    used
}

#[test]
#[ignore = "needs a lab host"]
fn free_memory_is_reclaimed_immediately() {
    let files = Directory::new("reclaim");
    let (spec, socket) = spec_with_balloon(&files, Some(silent_balloon()));
    let mut vm = start(spec);
    fill(&socket, ByteSize::from_mib(80));
    let kept = "busybox dd if=/dev/urandom of=/tmp/kept bs=1M count=8 2>/dev/null; \
        busybox md5sum /tmp/kept";
    let sum = ask(&socket, kept);
    ask(&socket, "busybox rm /tmp/file");
    let before = used(&mut vm, "reclaim-before");
    let reclaimed = reclaim(&mut vm);
    let after = used(&mut vm, "reclaim-after");
    let saved = before.checked_sub(after).unwrap_or(ByteSize::ZERO);
    let sizes = format!("snapshots: {before}, then {after}; reclaimed: {reclaimed}");
    println!("{sizes}");
    // Linux names only free blocks of 4 MiB, so the fragmentation of the memory decides how much of
    // the file is among them: between 40 MiB and 56 MiB in 65 runs.
    assert!(saved > ByteSize::from_mib(20), "{sizes}");
    // Both sizes are of the same pages, except for the few that the guest uses in the meantime.
    assert!(
        saved.as_u64().abs_diff(reclaimed.as_u64()) < 8 << 20,
        "{sizes}"
    );
    assert_eq!(ask(&socket, "busybox md5sum /tmp/kept"), sum);

    // The guest can use all of the memory again, and reclaim can be repeated.
    fill(&socket, ByteSize::from_mib(80));
    ask(&socket, "busybox rm /tmp/file");
    assert!(reclaim(&mut vm) > ByteSize::from_mib(20));
    // No free memory remains to be reclaimed.
    assert!(reclaim(&mut vm) < ByteSize::from_mib(8));
    vm.act(Action::Pause).unwrap();
    let refused = vm.reclaim_free_memory().unwrap_err();
    assert_eq!(refused.code(), ErrorCode::StateNotAllowed, "{refused}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_busy_guest_loses_no_memory_during_a_reclaim() {
    let files = Directory::new("reclaim-pressure");
    let (mut spec, socket) = spec_with_balloon(&files, Some(BalloonSpec::default()));
    spec.cpu.count = 2;
    spec.memory.size = ByteSize::from_mib(144);
    let mut vm = start(spec);
    // Continuous runs would delay the boot by minutes under nested virtualization.
    ask(&socket, "true");
    let writer = {
        let socket = socket.clone();
        thread::spawn(move || ask(&socket, PRESSURE))
    };
    let started = Instant::now();
    let mut sizes = Vec::new();
    // Free memory exists only while the processes sleep, so many runs discard nothing.
    while started.elapsed() < Duration::from_secs(3)
        || (sizes.iter().all(|size| *size == ByteSize::ZERO) && started.elapsed() < DEADLINE)
    {
        sizes.push(vm.reclaim_free_memory().unwrap());
        // The driver returns the reported pages to Linux only if it detects the end of the hinting
        // before the next start. The guest also needs time to fault its pages in again. This takes
        // longer under nested virtualization, so the interval increases.
        thread::sleep(Duration::from_millis(50) + started.elapsed() / 50);
    }
    let largest = sizes.iter().max().unwrap();
    println!("{} runs, up to {largest}", sizes.len());
    ask(&socket, ": >/tmp/enough");
    let output = writer.join().unwrap();
    assert!(!output.contains("no room"), "{output}");
    assert!(!output.contains("LOST"), "{output}");
    assert!(output.contains("rounds"), "{output}");
    assert!(*largest > ByteSize::ZERO);
}

#[test]
#[ignore = "needs a lab host"]
fn incremental_snapshots_contain_changes_before_and_after_a_reclaim() {
    let files = Directory::new("reclaim-changes");
    let (spec, socket) = spec_with_balloon(&files, Some(silent_balloon()));
    let mut vm = start(VmSpec {
        memory: kiln_spec::MemorySpec {
            track_changes: true,
            ..spec.memory
        },
        ..spec
    });
    fill(&socket, ByteSize::from_mib(60));
    vm.act(Action::Pause).unwrap();
    let full = save_paused(&mut vm, "reclaim-full");
    vm.act(Action::Resume).unwrap();
    let write = |name: &str| {
        let file = format!("busybox dd if=/dev/urandom of=/tmp/{name} bs=1M count=8 2>/dev/null");
        ask(&socket, &file);
    };
    write("before");
    ask(&socket, "busybox rm /tmp/file");
    assert!(reclaim(&mut vm) > ByteSize::from_mib(5));
    write("after");
    let sums = ask(&socket, "busybox md5sum /tmp/before /tmp/after");
    vm.act(Action::Pause).unwrap();
    let (changes, _) = save(&mut vm, "reclaim-increment", id(&full));
    vm.kill();
    drop(vm);

    let saved = SavedVm::open(&changes.0).unwrap();
    let saved = saved.with_parents(vec![full.0.clone()]);
    let memory = MemoryLoad::Lazy.into();
    let clock = kiln_spec::SavedClock::CatchUp;
    let mut vm = saved.restore(&memory, clock, None).unwrap();
    vm.act(Action::Resume).unwrap();
    // A restored guest does not confuse the command ID of this run with that of the previous one.
    assert!(reclaim(&mut vm) > ByteSize::from_mib(5));
    let restored = ask(&socket, "busybox md5sum /tmp/before /tmp/after");
    assert_eq!(restored, sums);
}
