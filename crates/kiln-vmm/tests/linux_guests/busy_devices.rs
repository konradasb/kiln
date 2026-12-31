//! VMs that are paused, saved and moved while all of their devices have outstanding requests.
//!
//! No request may be lost, repeated or left without a response. Each load therefore ends only after
//! all responses, and verifies them.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use std::{mem, thread};

use kiln_error_codes::ErrorCode;
use kiln_snapshot::MEMORY_FILE;
use kiln_spec::{DiskSpec, NetworkSpec, SerialOutput, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, MachineError, PausedMachine, Vm, VmState};

#[cfg(target_arch = "x86_64")]
use crate::confined_vm::wait_for;
#[cfg(target_arch = "x86_64")]
use crate::hotplug::{self, LIST_DISKS, NO_DISKS, disk_with, hotplug_spec, only_image};
use crate::machine::spec_with_root;
use crate::network_block_device::{NetworkBlockDevice, Served};
use crate::network_namespace::enter_with_tap;
use crate::overlays::{
    READ, empty_disk, prepare_full_storage, serving, start, with_full_storage, write,
};
use crate::own_process::has_run_alone;
use crate::restore::moved;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, outcome, save_paused};
use crate::vsock::ask;

/// The time limit for all loads together. They take a few seconds, or half a minute on a host that
/// is itself a VM.
const DEADLINE: Duration = Duration::from_mins(1);

/// The repeating intervals between interruptions of the guest.
const INTERVALS_MS: [u64; 5] = [1, 3, 7, 20, 45];

/// The number of interruptions. Afterwards, the guest must complete all loads without
/// interruptions, because an interruption could wake a device that has lost a notification.
const COUNT: usize = 20;

/// The size of the data that the host sends to the guest and receives back.
const NETWORK_BYTES: usize = 48 << 20;

/// Writes the whole disk several times in blocks of 4 KiB with a queue depth of 32, reads it, and
/// verifies the checksums.
const DISK_LOAD: &str = "fio --name=disk --filename=/dev/vdb --direct=1 --rw=randwrite --bs=4k \
    --iodepth=32 --ioengine=io_uring --size=64M --loops=2 --verify=crc32c --verify_fatal=1 \
    --verify_state_save=0";

/// Returns all received data.
const NETWORK_LOAD: &str = "busybox nc 10.200.0.1 5000 -e busybox cat";

/// Reads random numbers in small pieces.
const ENTROPY_LOAD: &str = "busybox dd if=/dev/hwrng of=/dev/null bs=64 count=16000";

/// The background loads of a guest. Each has a file for its output and one for its exit code.
const LOADS: [(&str, &str); 3] = [
    ("disk", DISK_LOAD),
    ("network", NETWORK_LOAD),
    ("entropy", ENTROPY_LOAD),
];

/// Returns the files and the spec of a VM with one device of each type.
fn vm_with_devices(name: &str) -> (Directory, PathBuf, VmSpec) {
    enter_with_tap("tap0", "10.200.0.1/24");
    let files = Directory::new(name);
    let (scratch, socket) = (files.0.join("disk"), files.0.join("socket"));
    File::create(&scratch).unwrap().set_len(64 << 20).unwrap();
    let mut spec = spec_with_root();
    spec.cpu.count = 2;
    spec.memory.size = ByteSize::from_mib(128);
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.disks.push(DiskSpec::new(scratch));
    spec.networks.push(NetworkSpec {
        tap: Some("tap0".to_owned()),
        ..NetworkSpec::default()
    });
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    spec.name_devices();
    (files, socket, spec)
}

/// Starts all loads in a guest. Returns the receiver of the complete data from the network.
fn start_loads(socket: &Path) -> Receiver<Vec<u8>> {
    let listener = TcpListener::bind("10.200.0.1:5000").unwrap();
    let (sender, received) = channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut writer = stream.try_clone().unwrap();
        let writing = thread::spawn(move || {
            writer.write_all(&network_bytes()).unwrap();
            writer.shutdown(Shutdown::Write).unwrap();
        });
        let mut received = Vec::with_capacity(NETWORK_BYTES);
        stream.read_to_end(&mut received).unwrap();
        writing.join().unwrap();
        let _ = sender.send(received);
    });
    let mut script =
        "busybox ifconfig eth0 10.200.0.2 netmask 255.255.255.0 up; cd /tmp; ".to_owned();
    for (name, load) in LOADS {
        let load = format!("({load}; echo $? >{name}.end) </dev/null >{name}.output 2>&1 & ");
        script.push_str(&load);
    }
    assert_eq!(ask(socket, &script), "\nexit 0\n");
    received
}

/// Prints the completed loads and the progress of the others, to distinguish a slow load from a
/// blocked one: `dd` reports its progress after this signal, and an active device raises further
/// interrupts.
const PROGRESS: &str = "grep . /tmp/*.end; for round in 1 2; do busybox killall -USR1 dd; \
    sleep 0.5; tail -n 3 /tmp/*.output; grep virtio /proc/interrupts; done";

/// Returns the data that the host sends. It consists of consecutive numbers, so that misplaced data
/// is detected.
fn network_bytes() -> Vec<u8> {
    let numbers = 0..u32::try_from(NETWORK_BYTES / 4).unwrap();
    numbers.flat_map(u32::to_le_bytes).collect()
}

/// Returns whether all loads in a guest have completed.
fn have_ended(socket: &Path) -> bool {
    let ends = ask(socket, "ls /tmp | grep -c end");
    ends.starts_with(&LOADS.len().to_string())
}

/// Checks that all loads in a guest have succeeded.
fn check_loads(socket: &Path, received: &Receiver<Vec<u8>>) {
    for (name, _) in LOADS {
        let output = ask(
            socket,
            &format!("cat /tmp/{name}.output; echo; cat /tmp/{name}.end"),
        );
        assert!(output.ends_with("\n0\n\nexit 0\n"), "{name}: {output}");
        if name == "entropy" {
            assert!(output.contains("16000+0 records in"), "{output}");
        }
    }
    let received = received.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(received.len(), NETWORK_BYTES);
    assert!(received == network_bytes(), "wrong data");
    let log = ask(socket, "busybox dmesg");
    for trouble in ["error", "BUG", "Call Trace", "timed out", "timeout,"] {
        assert!(!log.contains(trouble), "{trouble}: {log}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_with_busy_devices_can_be_paused_and_saved() {
    let (files, socket, mut spec) = vm_with_devices("busy-paused");
    // A request to a disk with an overlay has several steps. The other test uses a disk without
    // one.
    spec.disks[1].overlay = Some(files.0.join("overlay"));
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let received = start_loads(&socket);
    // The connections persist, because this VM is not moved.
    let path = socket.clone();
    let vsock_load = thread::spawn(move || {
        let numbers: Vec<_> = (1..=200_000).map(|number| number.to_string()).collect();
        let expected = format!("{}\n\nexit 0\n", numbers.join("\n"));
        while !have_ended(&path) {
            let answer = ask(&path, "busybox seq 1 200000");
            assert!(answer == expected, "wrong numbers");
        }
    });
    let deadline = Instant::now() + DEADLINE;
    for (count, interval) in INTERVALS_MS.into_iter().cycle().take(COUNT).enumerate() {
        assert!(!vsock_load.is_finished(), "all ended after {count} times");
        thread::sleep(Duration::from_millis(interval));
        vm.act(Action::Pause).unwrap();
        if count % 5 == 4 {
            drop(save_paused(&mut vm, "busy-snapshot"));
        }
        vm.act(Action::Resume).unwrap();
    }
    vsock_load.join().unwrap();
    assert!(Instant::now() < deadline);
    check_loads(&socket, &received);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_continues_if_its_storage_does_not_respond_in_time() {
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(1 << 20, 1 << 20);
    let files = Directory::new("stuck");
    let socket = files.0.join("socket");
    let mut spec = serving(NetworkBlockDevice::path(), Path::new("/unused"), &socket);
    spec.disks[1].overlay = None;
    spec.memory.size = ByteSize::from_mib(128);
    let mut vm = start(spec);

    // A guest reads its disks during the boot.
    ask(&socket, "true");
    let stuck = served.lock().unwrap();
    let flush = "(echo KILN | dd of=/dev/vdb bs=512 conv=fsync,sync; echo ENDED $? >/tmp/end) \
        </dev/null >/dev/null 2>&1 &";
    ask(&socket, flush);
    ask(&socket, "sleep 0.3");
    let first = Directory::new("stuck-first");
    vm.save(first.files()).unwrap();
    let error = outcome(&mut vm).unwrap_err();
    assert_eq!(error.code(), ErrorCode::DeviceStuck, "{error}");
    let device = "the disk `disk1` in PCI slot ";
    assert!(error.to_string().starts_with(device), "{error}");
    // The copy of the memory was complete, and has filled the file.
    let memory = fs::metadata(first.0.join(MEMORY_FILE)).unwrap();
    assert_eq!(memory.len(), 0);
    // The rest of the guest continues to run, and so does the flush.
    assert_eq!(vm.state(), VmState::Running);
    assert_eq!(ask(&socket, "cat /tmp/end 2>/dev/null; true"), "\nexit 0\n");
    drop(stuck);
    let deadline = Instant::now() + DEADLINE;
    while !ask(&socket, "cat /tmp/end").contains("ENDED 0") {
        assert!(Instant::now() < deadline, "the flush does not end");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(&served.lock().unwrap().content[..5], b"KILN\n");

    vm.act(Action::Pause).unwrap();
    drop(save_paused(&mut vm, "stuck-second"));
    vm.act(Action::Resume).unwrap();
    let read = "echo 3 >/proc/sys/vm/drop_caches; busybox head -c 4 /dev/vdb";
    assert_eq!(ask(&socket, read), "KILN\nexit 0\n");
}

/// Kills a VM whose third disk has a flush without a response.
fn kill_with_stuck_disk(vm: &mut Vm, served: &Mutex<Served>, socket: &Path) {
    thread::scope(|scope| {
        let (sender, is_stuck) = channel();
        // The kernel ends the threads of the disk only after the last response.
        scope.spawn(move || {
            let _stuck = served.lock().unwrap();
            sender.send(()).unwrap();
            thread::sleep(Duration::from_secs(9));
        });
        is_stuck.recv().unwrap();
        let flush = "(echo KILN | dd of=/dev/vdc bs=512 conv=fsync,sync) \
            </dev/null >/dev/null 2>&1 &";
        ask(socket, flush);
        ask(socket, "sleep 0.3");
        vm.kill();
    });
}

/// The guest does not flush its write, so only Kiln knows where the overlay contains it.
#[test]
#[ignore = "needs a lab host"]
fn a_stuck_disk_does_not_affect_the_overlay_of_another_disk() {
    // A dropped machine leaves its stuck disk open until the end of the process.
    if has_run_alone() {
        return;
    }
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(1 << 20, 1 << 20);
    let base = empty_disk("beside-stuck-base");
    let [overlay, socket] = ["beside-stuck-overlay", "beside-stuck-socket"].map(ScratchFile::new);
    let spec = serving(base.path(), overlay.path(), socket.path());
    let mut with_stuck = spec.clone();
    let stuck = DiskSpec::new(NetworkBlockDevice::path());
    with_stuck.disks.push(stuck);
    let mut vm = start(with_stuck);
    let written = ask(socket.path(), &write("written"));
    assert!(written.ends_with("exit 0\n"), "{written}");

    kill_with_stuck_disk(&mut vm, &served, socket.path());
    // The machine was dropped because of the stuck disk.
    vm.act(Action::Start).unwrap_err();
    drop(vm);

    let _vm = start(spec);
    assert_eq!(ask(socket.path(), READ), "written\nexit 0\n");
    mem::forget(storage);
}

#[test]
#[ignore = "needs a lab host"]
fn a_stop_reports_lost_writes_beside_a_stuck_disk() {
    // A dropped machine leaves its stuck disk open until the end of the process.
    if has_run_alone() {
        return;
    }
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(1 << 20, 1 << 20);
    let base = empty_disk("lost-stuck-base");
    let [overlay, socket] = ["lost-stuck-overlay", "lost-stuck-socket"].map(ScratchFile::new);
    let mut spec = serving(base.path(), overlay.path(), socket.path());
    spec.disks.push(DiskSpec::new(NetworkBlockDevice::path()));
    prepare_full_storage();
    let mut vm = start(spec);
    let written = ask(socket.path(), &write("written"));
    assert!(written.ends_with("exit 0\n"), "{written}");
    with_full_storage(|| kill_with_stuck_disk(&mut vm, &served, socket.path()));
    let error = vm.stop_cause().unwrap().error.as_ref().unwrap();
    assert!(
        matches!(error, MachineError::LastWritesLost { .. }),
        "{error}"
    );
    mem::forget(storage);
}

/// The guest writes directly to the eject register, because its kernel ejects a device only after
/// all requests have ended. The test needs I/O ports for this.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn a_guest_that_ejects_busy_devices_does_not_delay_the_control_thread() {
    const BUSY: usize = 16;
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(64 << 20, 64 << 20);
    let files = Directory::new("ejected-busy");
    let idle = disk_with(&files, "idle", "IDLE");
    let (spec, socket) = hotplug_spec(&files);
    let vm = hotplug::start(spec);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    // The idle disk has the lowest slot of all, so the VM removes it last.
    vm.add_disk("idle", &idle).unwrap();
    for index in 0..BUSY {
        let path = NetworkBlockDevice::path();
        let disk = DiskSpec {
            id: Some(format!("busy{index}")),
            read_only: true,
            ..DiskSpec::new(path)
        };
        let file = File::open(path).unwrap();
        vm.call(move |vm| vm.add_disk(disk, only_image(file)))
            .unwrap();
    }
    // The last of the disks is `vdr`: the root disk, the idle one and 16 others.
    wait_for(&socket, "ls /dev/vdr", "/dev/vdr");

    // Each disk reads another part of the storage, which is not in the page cache of the host.
    let stuck = served.lock().unwrap();
    let read = "part=2; for disk in /dev/vd[c-r]; do part=$((part + 3)); \
        dd if=$disk of=/dev/null bs=4096 count=1 skip=$((part * 256)) </dev/null >/dev/null 2>&1 & \
        done; sleep 0.5; echo started";
    assert!(ask(&socket, read).starts_with("started"));
    // The slots 4 to 20, in the eject register at port 0x618. The slots below have the root disk,
    // the vsock device and the entropy device.
    let eject = "(sleep 0.3; printf '\\360\\377\\037' | dd of=/dev/port bs=1 seek=1560) \
        </dev/null >/dev/null 2>&1 &";
    ask(&socket, eject);
    let deadline = Instant::now() + DEADLINE;
    let mut longest = Duration::ZERO;
    loop {
        let started = Instant::now();
        let has_idle = vm.disks().contains(&"idle".to_owned());
        longest = longest.max(started.elapsed());
        if !has_idle {
            break;
        }
        assert!(Instant::now() < deadline, "the idle disk stays");
        thread::sleep(Duration::from_millis(1));
    }
    // Each byte of the register can cause a round of its own.
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(1) {
        let asked = Instant::now();
        assert_eq!(vm.disks().len(), BUSY + 1);
        longest = longest.max(asked.elapsed());
    }
    assert!(longest < Duration::from_secs(1), "{longest:?}");

    // A stop completes the removals, although the storage responds only later.
    thread::scope(|scope| {
        let restart = scope.spawn(|| {
            vm.call(|vm| {
                vm.kill();
                vm.act(Action::Start).unwrap();
            });
        });
        thread::sleep(Duration::from_secs(1));
        drop(stuck);
        restart.join().unwrap();
    });
    assert_eq!(vm.disks(), ["disk0"]);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_with_busy_devices_can_be_moved() {
    static IS_DONE: AtomicBool = AtomicBool::new(false);
    let (_files, socket, spec) = vm_with_devices("busy-moved");
    let mut running = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    let received = start_loads(&socket);
    // A move resets all connections, including outstanding data.
    let path = socket.clone();
    let vsock_load = thread::spawn(move || {
        while !IS_DONE.load(Ordering::Relaxed) {
            if let Ok(mut stream) = UnixStream::connect(&path) {
                let _ = stream.write_all(b"connect 1024\nbusybox seq 1 200000\n");
                let _ = stream.read_to_end(&mut Vec::new());
            }
            thread::sleep(Duration::from_millis(1));
        }
    });
    let deadline = Instant::now() + DEADLINE;
    for interval in INTERVALS_MS.into_iter().cycle().take(COUNT) {
        thread::sleep(Duration::from_millis(interval));
        running = moved(running.pause().unwrap()).resume().unwrap();
    }
    assert!(!have_ended(&socket), "all ended before the last time");
    while !have_ended(&socket) {
        assert!(
            Instant::now() < deadline,
            "no end: {}",
            ask(&socket, PROGRESS)
        );
        thread::sleep(Duration::from_millis(20));
    }
    check_loads(&socket, &received);
    IS_DONE.store(true, Ordering::Relaxed);
    drop(running);
    vsock_load.join().unwrap();
}
