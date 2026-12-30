//! VMs that are paused, saved and moved while all of their devices have outstanding requests.
//!
//! No request may be lost, repeated or left without a response. Each load therefore ends only after
//! all responses, and verifies them.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_snapshot::MEMORY_FILE;
use kiln_spec::{DiskSpec, NetworkSpec, SerialOutput, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, PausedMachine, Vm, VmState};

use crate::machine::spec_with_root;
use crate::network_block_device::NetworkBlockDevice;
use crate::network_namespace::enter_with_tap;
use crate::overlays::{serving, start};
use crate::restore::moved;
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
