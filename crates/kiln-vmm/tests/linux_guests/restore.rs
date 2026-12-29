//! Guests that continue in another machine.

use std::fs;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_memory::{Backing, GuestMemory};
use kiln_spec::{
    DiskSpec, NetworkBackend, NetworkSpec, OnReboot, SavedClock, SerialOutput, VmSpec, VsockSpec,
};
use kiln_units::ByteSize;
use kiln_vmm::{
    Action, MachineEvent, MachineState, PausedMachine, RestingMachine, RestoredDisks, StopReason,
    Vm, VmState,
};
use serde_json::{Value, json};

use crate::machine::spec_with_root;
use crate::scratch_file::ScratchFile;
use crate::vsock::ask;

/// The time limit for a guest.
const DEADLINE: Duration = Duration::from_secs(60);

/// Returns a guest that runs a script as its init, and prints to a file.
pub(crate) fn scripted(script: &str, output: &Path) -> VmSpec {
    let mut spec = spec_with_root();
    spec.cpu.count = 3;
    spec.memory.size = ByteSize::from_mib(128);
    spec.serial.output = SerialOutput::File;
    spec.serial.path = Some(output.to_owned());
    spec.boot.arguments = Some("console=ttyS0 root=/dev/vda ro reboot=k panic=-1".to_owned());
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{script}\""));
    spec
}

/// Returns a copy of the memory.
pub(crate) fn copy(memory: &GuestMemory) -> GuestMemory {
    const CHUNK: usize = 1 << 20;
    let layout: Vec<_> = memory.regions().map(|(range, _)| range).collect();
    let copy = GuestMemory::new(&layout, Backing::Private).unwrap();
    let mut bytes = vec![0; CHUNK];
    for range in layout {
        for offset in (0..range.size.as_usize()).step_by(CHUNK) {
            let address = range.start.checked_add(ByteSize::from_usize(offset));
            memory.read_bytes(address.unwrap(), &mut bytes).unwrap();
            // Unused memory remains unallocated.
            if !is_zero(&bytes) {
                copy.write_bytes(address.unwrap(), &bytes).unwrap();
            }
        }
    }
    copy
}

/// Returns whether all bytes are zero. A comparison with an array would work by byte in this build.
fn is_zero(bytes: &[u8]) -> bool {
    let (words, rest) = bytes.as_chunks::<16>();
    words.iter().all(|word| u128::from_ne_bytes(*word) == 0) && rest.iter().all(|byte| *byte == 0)
}

/// Returns the state and the memory of a machine, and drops the machine, because two machines
/// cannot use the same disks. The state has the form of the snapshot file.
pub(crate) fn save(machine: PausedMachine) -> (Value, GuestMemory) {
    let machine = machine.rest().unwrap();
    let state = serde_json::to_value(machine.state().unwrap()).unwrap();
    (state, copy(machine.memory()))
}

/// Restores a machine in a new one that shares nothing with it.
pub(crate) fn moved(machine: PausedMachine) -> PausedMachine {
    let (state, memory) = save(machine);
    let restored = serde_json::from_value(state.clone()).unwrap();
    let machine = RestingMachine::restore(
        restored,
        memory,
        RestoredDisks::default(),
        SavedClock::CatchUp,
        None,
    )
    .unwrap();
    let restored = serde_json::to_value(machine.state().unwrap()).unwrap();
    assert_same("", &comparable(restored), &comparable(state));
    machine.wake()
}

/// Returns a state without the fields that change while no guest runs, or that KVM changes.
pub(crate) fn comparable(mut state: Value) -> Value {
    /// The current count of the timer (TMCCT) in the local APIC, as an offset in hexadecimal
    /// digits.
    const TIME_LEFT: usize = 0x390 * 2;
    /// The processor priority (PPR) in the local APIC, which is derived from other registers on
    /// demand.
    const PRIORITY: usize = 0xa0 * 2;
    /// The control registers of the virtual and the physical timer on aarch64. KVM derives a bit,
    /// which states that the timer has expired, from the counter.
    const TIMERS: [&str; 2] = ["0x603000000013df19", "0x603000000013df11"];
    for vcpu in state["vcpus"].as_array_mut().unwrap() {
        let state = &mut vcpu["state"];
        for register in state["registers"].as_array_mut().into_iter().flatten() {
            if TIMERS.contains(&register["id"].as_str().unwrap()) {
                let (low, rest) = register["value"].as_str().unwrap().split_at(2);
                let low = u8::from_str_radix(low, 16).unwrap() & !(1 << 2);
                register["value"] = format!("{low:02x}{rest}").into();
            }
        }
        // On aarch64, the state of a vCPU has no local APIC.
        let Some(local_apic) = state["local_apic"].as_str() else {
            continue;
        };
        let mut local_apic = local_apic.to_owned();
        for register in [TIME_LEFT, PRIORITY] {
            local_apic.replace_range(register..register + 8, "00000000");
        }
        state["local_apic"] = local_apic.into();
        for (_, register) in state["system"].as_object_mut().unwrap() {
            // KVM sets the accessed bit of each segment, including unusable ones.
            if let Some(attributes) = register.get_mut("attributes") {
                *attributes = (attributes.as_u64().unwrap() | 1).into();
            }
        }
    }
    state
}

/// Compares two values, and reports the path of the first difference, because a whole state is too
/// long to read.
pub(crate) fn assert_same(path: &str, left: &Value, right: &Value) {
    match (left, right) {
        (Value::Object(left), Value::Object(right)) if left.len() == right.len() => {
            for (name, value) in left {
                assert_same(&format!("{path}.{name}"), value, &right[name]);
            }
        }
        (Value::Array(left), Value::Array(right)) if left.len() == right.len() => {
            for (index, pair) in left.iter().zip(right).enumerate() {
                assert_same(&format!("{path}[{index}]"), pair.0, pair.1);
            }
        }
        _ => assert_eq!(left, right, "{path}"),
    }
}

/// Runs a guest that is moved to a new machine repeatedly, at these repeating intervals. Returns
/// the final event and the number of moves.
fn run_and_move(spec: &VmSpec, intervals_ms: &[u64]) -> (MachineEvent, usize) {
    let started = Instant::now();
    let mut machine = PausedMachine::new(spec.clone(), None).unwrap();
    let mut count = 0;
    let mut intervals = intervals_ms.iter().cycle();
    loop {
        let output = || fs::read_to_string(spec.serial.path.as_ref().unwrap()).unwrap();
        let is_late = started.elapsed() > DEADLINE;
        assert!(!is_late, "no end after {count} moves:\n{}", output());
        let running = machine.resume().unwrap();
        // Under nested virtualization, each new VM slows down all guests of the host, also those of
        // other tests. The intervals therefore increase.
        let interval = Duration::from_millis(*intervals.next().unwrap()) + started.elapsed() / 100;
        if let Some(event) = running.events().wait(interval) {
            return (event, count);
        }
        let paused = running.pause().unwrap();
        if let Some(event) = paused.events().take() {
            return (event, count);
        }
        machine = moved(paused);
        count += 1;
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_boots_and_works_during_continuous_moves() {
    // Each round reads the root disk without the cache, writes a part of it to the other disk, and
    // prints the time. The kernel logs a message at each move, which would interrupt lines on the
    // console. The log is therefore disabled on the console, and printed at the end.
    let script = "busybox dmesg -n 1; busybox mount -t proc proc /proc; for round in 1 2; do \
        echo 3 >/proc/sys/vm/drop_caches; \
        for part in 0 1 2; do \
          busybox dd if=/dev/vda bs=1M skip=$((part * 8)) count=8 2>/dev/null | busybox md5sum & \
        done; wait; \
        busybox dd if=/dev/vda of=/dev/vdb bs=1M count=8 conv=fsync 2>/dev/null; \
        read uptime rest </proc/uptime; echo ROUND $round AT $uptime; done; \
        echo CPUS $(busybox nproc); busybox dmesg; busybox stty sane; busybox poweroff -f";
    let (file, disk) = (ScratchFile::new("moved"), ScratchFile::new("written"));
    let size = ByteSize::from_mib(8).as_usize();
    fs::write(disk.path(), vec![0; size]).unwrap();
    let mut spec = scripted(script, file.path());
    let root = spec.disks[0].path.clone();
    spec.disks.push(DiskSpec::new(disk.path()));
    let (event, count) = run_and_move(&spec, &[1, 3, 10, 20, 40]);
    let output = fs::read_to_string(file.path()).unwrap();
    println!("{output}\nmoved {count} times");
    assert!(matches!(event, MachineEvent::PowerOff), "{event:?}");
    assert!(count > 10, "{count}");

    // The disk had the same contents in each round.
    let mut sums: Vec<_> = output
        .lines()
        .filter(|line| line.ends_with("  -"))
        .collect();
    assert_eq!(sums.len(), 6);
    sums.sort_unstable();
    sums.dedup();
    assert_eq!(sums.len(), 3, "{sums:?}");
    let expected = fs::read(root).unwrap();
    assert!(fs::read(disk.path()).unwrap() == expected[..size]);
    let times = output.lines().filter(|line| line.starts_with("ROUND"));
    let times = times.map(|line| line.rsplit(' ').next().unwrap().parse::<f64>().unwrap());
    assert!(times.is_sorted());
    assert!(output.contains("CPUS 3"));
    for trouble in [
        "BUG",
        "WARNING: CPU",
        "Oops",
        "Call Trace",
        "stall",
        "lockup",
        "unstable",
        "I/O error",
        "timed out",
    ] {
        assert!(!output.contains(trouble), "{trouble}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn the_host_reaches_a_restored_guest() {
    let socket = ScratchFile::new("restored-vsock");
    let mut spec = spec_with_root();
    spec.cpu.count = 2;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.networks.push(NetworkSpec {
        backend: NetworkBackend::Automatic,
        ..Default::default()
    });
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.path().to_owned()),
        ..Default::default()
    });
    spec.name_devices();
    let running = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    let address = |output: &str| {
        let line = output.lines().find(|line| line.contains("link/ether"));
        line.unwrap().trim().to_owned()
    };
    let link = "busybox ip link show eth0";
    let before = address(&ask(socket.path(), link));
    ask(socket.path(), "echo kept >/tmp/file");
    // A move closes open connections, and new ones are possible.
    let _open = UnixStream::connect(socket.path()).unwrap();

    let running = moved(running.pause().unwrap()).resume().unwrap();
    assert_eq!(
        ask(socket.path(), "busybox cat /tmp/file"),
        "kept\n\nexit 0\n"
    );
    assert_eq!(address(&ask(socket.path(), link)), before);
    let gateway = NetworkSpec::GATEWAY;
    let ping = ask(
        socket.path(),
        &format!("busybox ping -c 3 -i 0.1 -w 5 {gateway}"),
    );
    assert!(ping.contains(" 0% packet loss"), "{ping}");
    drop(running);
}

/// Prints how a guest sees its first processor.
const PRINT_PROCESSOR: &str = "busybox mount -t proc proc /proc; \
    busybox mount -t sysfs sysfs /sys; \
    echo CPU $(busybox grep -m1 -e ^microcode -e ^Features /proc/cpuinfo) \
    $(busybox cat /sys/devices/system/cpu/cpu0/cache/index*/type)";

/// Restores a guest that then reboots, and that powers off in its second run. Calls a function
/// between the two machines. Returns the stopped VM, and the output of both runs.
fn restart_after_restore(
    name: &str,
    change: impl FnOnce(&mut VmSpec),
    between: impl FnOnce(),
) -> (Vm, String) {
    let output = ScratchFile::new(name);
    let disk = ScratchFile::new(&format!("{name}-starts"));
    fs::write(disk.path(), format!("{:<1024}", "0\n")).unwrap();
    let script = format!(
        "{PRINT_PROCESSOR}; read count </dev/vdb; count=$((count + 1)); \
        echo $count | dd of=/dev/vdb conv=fsync,sync 2>/dev/null; echo START $count; \
        if [ $count = 2 ]; then busybox poweroff -f; fi; busybox sleep 1; busybox reboot -f"
    );
    let mut spec = scripted(&script, output.path());
    spec.disks.push(DiskSpec::new(disk.path()));
    spec.lifecycle.on_reboot = OnReboot::Restart;
    change(&mut spec);
    spec.name_devices();
    let running = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    let deadline = Instant::now() + DEADLINE;
    while !fs::read_to_string(output.path())
        .unwrap()
        .contains("\nSTART 1")
    {
        assert!(Instant::now() < deadline, "the guest does not start");
        thread::sleep(Duration::from_millis(1));
    }
    let (state, memory) = save(running.pause().unwrap());
    between();
    let state: MachineState = serde_json::from_value(state).unwrap();
    let mut vm = Vm::restore(
        state,
        memory,
        RestoredDisks::default(),
        SavedClock::CatchUp,
        None,
    )
    .unwrap();
    assert_eq!(vm.state(), VmState::Paused);
    vm.act(Action::Resume).unwrap();
    while vm.state() == VmState::Running {
        assert!(Instant::now() < deadline, "the guest does not end");
        thread::sleep(Duration::from_millis(1));
        vm.take_events();
    }
    (vm, fs::read_to_string(output.path()).unwrap())
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_can_reboot() {
    let (vm, _) = restart_after_restore("restarted", |_| {}, || {});
    let stop = vm.stop_cause().unwrap();
    assert_eq!(stop.reason, StopReason::PoweredOff, "{stop:?}");
    assert_eq!(vm.reboot_count(), 1);
}

#[test]
#[ignore = "needs a lab host"]
fn a_reboot_after_a_restore_preserves_the_processor() {
    // On aarch64, KVM accepts no change of the features after the first run of a vCPU.
    let limit = |spec: &mut VmSpec| {
        if cfg!(target_arch = "aarch64") {
            let profile = json!({ "architecture": "aarch64", "without": ["atomics"] });
            spec.cpu.profile = Some(serde_json::from_value(profile).unwrap());
        }
    };
    let (vm, output) = restart_after_restore("same-processor", limit, || {});
    let stop = vm.stop_cause().unwrap();
    assert_eq!(stop.reason, StopReason::PoweredOff, "{stop:?}");
    let processors: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("CPU "))
        .collect();
    println!("{processors:?}");
    assert!(
        processors.len() == 2 && processors[0].len() > 20,
        "{output}"
    );
    assert_eq!(processors[0], processors[1]);
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_needs_its_kernel_file_only_for_a_reboot() {
    let file = ScratchFile::new("own-kernel");
    let path = file.path().to_owned();
    fs::copy(spec_with_root().boot.kernel.unwrap(), file.path()).unwrap();
    // The memory is on both sides of the gap below 4 GiB, and Linux allocates it from the top.
    let change = |spec: &mut VmSpec| {
        spec.boot.kernel = Some(path);
        spec.memory.size = ByteSize::from_mib(3584);
    };
    let (vm, _) = restart_after_restore("kernel-gone", change, || drop(file));
    let stop = vm.stop_cause().unwrap();
    assert_eq!(stop.reason, StopReason::Failed, "{stop:?}");
    let error = stop.error.as_ref().unwrap();
    assert_eq!(error.code(), ErrorCode::KernelNotRead, "{error}");
}

/// The vCPU threads of a new machine are still starting. KVM on aarch64 cannot read the state of
/// the interrupt controller during a system call for a vCPU.
#[test]
#[ignore = "needs a lab host"]
fn a_new_machine_can_be_saved_immediately() {
    let output = ScratchFile::new("new-machine");
    let mut spec = scripted("busybox poweroff -f", output.path());
    spec.cpu.count = 4;
    for _ in 0..10 {
        let machine = PausedMachine::new(spec.clone(), None).unwrap();
        machine.rest().unwrap().state().unwrap();
    }
}
