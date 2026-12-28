//! Guests with devices that other processes implement (vhost-user). The back ends are threads of
//! the test, and the passt of the lab host.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_spec::{BalloonSpec, HugePages, OnReboot, SerialOutput, VhostUserSpec, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vhost_user::{Service, TestBackEnd};
use kiln_vmm::{Action, Vm, VmState};
use serde_json::json;

use crate::confined_vm::ConfinedVm;
use crate::machine::spec_with_root;
use crate::snapshots::{Directory, outcome, restore_with, save_paused};
use crate::vsock::ask;

/// The time limit for each step.
const PATIENCE: Duration = Duration::from_secs(60);

/// `VHOST_USER_F_PROTOCOL_FEATURES`, version 1, indirect descriptors and event indexes, and the
/// flush command of disks.
pub(crate) const FEATURES: u64 = 1 << 30 | 1 << 32 | 1 << 28 | 1 << 29 | 1 << 9;

/// The size of the disks.
pub(crate) const DISK_SIZE: usize = 8 << 20;

/// Writes 4 MiB of random data to the vhost-user disk, and prints whether it can be read again.
pub(crate) const WRITE: &str = "busybox dd if=/dev/urandom of=/tmp/data bs=1M count=4 2>/dev/null; \
                     busybox dd if=/tmp/data of=/dev/vdb bs=64k oflag=direct 2>/dev/null; \
                     busybox dd if=/dev/vdb bs=64k count=64 iflag=direct 2>/dev/null | \
                     busybox cmp - /tmp/data && echo same";

/// The output of [`WRITE`].
pub(crate) const SAME: &str = "same\n\nexit 0\n";

/// Returns an empty disk.
pub(crate) fn disk() -> Service {
    Service::Disk(Arc::new(Mutex::new(vec![0; DISK_SIZE])))
}

/// Returns a device of a type with a back end at this socket.
pub(crate) fn device(kind: &str, socket: &Path) -> VhostUserSpec {
    serde_json::from_value(json!({ "type": kind, "socket": socket })).unwrap()
}

/// Returns a guest with a device that runs commands, and the socket for the commands.
pub(crate) fn spec(files: &Directory, device: VhostUserSpec) -> (VmSpec, PathBuf) {
    let socket = files.0.join("vsock");
    let mut spec = spec_with_root();
    spec.memory.size = ByteSize::from_mib(128);
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    spec.vhost_user.push(device);
    (spec, socket)
}

/// Starts a VM.
pub(crate) fn start(spec: VmSpec) -> Vm {
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    vm
}

/// Waits until a guest has rebooted this number of times.
fn wait_for_reboots(vm: &mut Vm, count: u64) {
    let deadline = Instant::now() + PATIENCE;
    while vm.reboot_count() < count {
        assert_eq!(vm.state(), VmState::Running, "{:?}", vm.stop_cause());
        assert!(Instant::now() < deadline, "the guest does not reboot");
        thread::sleep(Duration::from_millis(1));
        vm.take_events();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_uses_a_disk_of_another_process() {
    for pages in [
        HugePages::Transparent,
        HugePages::Off,
        HugePages::Reserved2Mib,
    ] {
        let files = Directory::new("vhost-user-disk");
        let back_end = files.0.join("disk");
        let service = disk();
        let _back_end = TestBackEnd::start(&back_end, service.clone(), FEATURES);
        let (mut spec, socket) = spec(&files, device("block", &back_end));
        spec.memory.huge_pages = pages;
        let vm = start(spec);
        let size = ask(&socket, "cat /sys/block/vdb/size");
        assert_eq!(size, format!("{}\n\nexit 0\n", DISK_SIZE / 512));
        assert_eq!(ask(&socket, WRITE), SAME, "{pages:?}");
        let Service::Disk(content) = service else {
            unreachable!("the service is a disk");
        };
        assert!(
            content.lock().unwrap()[..4 << 20]
                .iter()
                .any(|byte| *byte != 0)
        );
        drop(vm);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_does_not_notice_restarts_of_a_back_end() {
    let files = Directory::new("vhost-user-restart");
    let path = files.0.join("disk");
    let service = disk();
    let mut back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
    let (spec, socket) = spec(&files, device("block", &path));
    let vm = ConfinedVm::new(start(spec), ThreadKind::Control);
    ask(&socket, "true");
    let writing = thread::spawn(move || ask(&socket, &format!("{WRITE}; {WRITE}; {WRITE}")));
    let mut restarts = 0;
    while !writing.is_finished() {
        thread::sleep(Duration::from_millis(20));
        drop(back_end);
        back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
        restarts += 1;
    }
    assert_eq!(writing.join().unwrap(), "same\nsame\nsame\n\nexit 0\n");
    assert!(restarts > 2, "{restarts}");
    assert_eq!(vm.call(|vm| vm.state()), VmState::Running);
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_reboots_with_and_without_a_back_end() {
    let files = Directory::new("vhost-user-reboot");
    let path = files.0.join("disk");
    let service = disk();
    let back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
    let (mut spec, socket) = spec(&files, device("block", &path));
    spec.lifecycle.on_reboot = OnReboot::Restart;
    let mut vm = start(spec);
    assert_eq!(ask(&socket, WRITE), SAME);
    ask(&socket, "busybox reboot -f");
    wait_for_reboots(&mut vm, 1);
    assert_eq!(ask(&socket, WRITE), SAME);

    // The request in flight will never be completed.
    back_end.hold_requests(true);
    let read = "busybox dd if=/dev/vdb of=/dev/null count=1 iflag=direct >/dev/null 2>&1 &";
    ask(&socket, read);
    back_end.wait_for_held(1);
    drop(back_end);
    ask(&socket, "busybox reboot -f");
    wait_for_reboots(&mut vm, 2);
    let _back_end = TestBackEnd::start(&path, service, FEATURES);
    assert_eq!(ask(&socket, WRITE), SAME);
}

#[test]
#[ignore = "needs a lab host"]
fn a_saved_guest_continues_with_another_back_end() {
    let files = Directory::new("vhost-user-saved");
    let path = files.0.join("disk");
    let service = disk();
    let back_end = TestBackEnd::start(&path, service.clone(), FEATURES);
    let (mut spec, socket) = spec(&files, device("block", &path));
    spec.balloon = Some(BalloonSpec::default());
    let mut vm = start(spec);
    assert_eq!(ask(&socket, WRITE), SAME);
    // Kiln cannot tell which free memory the back end writes.
    let refused = vm.reclaim_free_memory().unwrap_err();
    assert_eq!(refused.code(), ErrorCode::HiddenByBackEnd);

    // The guest writes during the snapshot, and continues afterwards.
    let directory = Directory::new("vhost-user-snapshot");
    ask(&socket, &format!("({WRITE}) >/tmp/result &"));
    vm.save(directory.files()).unwrap();
    outcome(&mut vm).unwrap();
    let wait = "while ! busybox grep same /tmp/result; do busybox usleep 10000; done";
    assert_eq!(ask(&socket, wait), SAME);
    vm.kill();
    drop(vm);
    drop(back_end);

    let missing = restore_with(&directory, json!({})).unwrap_err();
    assert_eq!(missing.code(), ErrorCode::BackEndNotUsable, "{missing}");
    let other = files.0.join("other");
    let overrides = json!({ "vhost_user": { "vhost0": { "socket": other } } });
    let smaller = Service::Disk(Arc::new(Mutex::new(vec![0; DISK_SIZE / 2])));
    let back_end = TestBackEnd::start(&other, smaller, FEATURES);
    let refused = restore_with(&directory, overrides.clone()).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::StateNotRestorable, "{refused}");
    drop(back_end);
    let _back_end = TestBackEnd::start(&other, service, FEATURES);
    let mut vm = restore_with(&directory, overrides).unwrap();
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(&socket, wait), SAME);
    assert_eq!(ask(&socket, WRITE), SAME);
}

#[test]
#[ignore = "needs a lab host"]
fn a_device_with_state_prevents_a_snapshot() {
    let files = Directory::new("vhost-user-state");
    let path = files.0.join("console");
    let _back_end = TestBackEnd::start(&path, Service::Network, FEATURES);
    let (spec, _) = spec(&files, device("console", &path));
    let mut vm = start(spec);
    let directory = Directory::new("vhost-user-refused");
    let refused = vm.save(directory.files()).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::HiddenByBackEnd);
    assert_eq!(vm.state(), VmState::Running);
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_uses_several_queue_pairs_of_another_process() {
    /// The features for disks, and `VIRTIO_NET_F_MQ`.
    const SEVERAL_PAIRS: u64 = FEATURES | 1 << 22;
    let files = Directory::new("vhost-user-pairs");
    let path = files.0.join("network");
    let back_end = TestBackEnd::start(&path, Service::Network, SEVERAL_PAIRS);
    let mut card = device("network", &path);
    card.queues = Some(4);
    let (mut spec, socket) = spec(&files, card);
    spec.cpu.count = 2;
    let mut vm = start(spec);
    let queues = "busybox ifconfig eth0 198.18.0.2 up; busybox ls /sys/class/net/eth0/queues";
    let both_pairs = "rx-0\nrx-1\ntx-0\ntx-1\n\nexit 0\n";
    assert_eq!(ask(&socket, queues), both_pairs);
    // Linux selects a pair for each vCPU.
    back_end.wait_for_queues(4);
    // Nothing answers, so the guest repeats its ARP request.
    let send = "busybox ping -c 2 -W 1 198.18.0.1 >/dev/null";
    ask(&socket, send);
    assert!(back_end.completed_count() > 0);

    let saved = save_paused(&mut vm, "vhost-user-pairs-saved");
    vm.kill();
    drop((vm, back_end));
    let back_end = TestBackEnd::start(&path, Service::Network, SEVERAL_PAIRS);
    let mut vm = restore_with(&saved, json!({})).unwrap();
    vm.act(Action::Resume).unwrap();
    back_end.wait_for_queues(4);
    ask(&socket, send);
    assert!(back_end.completed_count() > 0);
}

/// Returns whether a process accepts connections at this path. A connection would disturb passt,
/// which serves one client at a time.
fn is_listening(socket: &Path) -> bool {
    /// The flags of a listening socket: `__SO_ACCEPTCON`.
    const LISTENING: &str = " 00010000 ";
    let sockets = std::fs::read_to_string("/proc/net/unix").unwrap();
    let path = socket.to_str().unwrap();
    let mut lines = sockets.lines();
    lines.any(|line| line.ends_with(path) && line.contains(LISTENING))
}

/// A passt process for one guest, which ends on drop.
struct Passt(Child);

impl Passt {
    /// Starts passt, which listens at a socket.
    fn start(socket: &Path) -> Self {
        let mut command = Command::new("passt");
        command.args(["--vhost-user", "--foreground", "--quiet", "--ipv4-only"]);
        command.args(["--address", "198.18.0.2", "--netmask", "30"]);
        command.args(["--gateway", "198.18.0.1", "--socket"]);
        let process = command.arg(socket).stdin(Stdio::null()).spawn().unwrap();
        let deadline = Instant::now() + PATIENCE;
        while !is_listening(socket) {
            assert!(Instant::now() < deadline, "passt does not listen");
            thread::sleep(Duration::from_millis(1));
        }
        Self(process)
    }
}

impl Drop for Passt {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_uses_a_network_of_passt() {
    let files = Directory::new("vhost-user-passt");
    let path = files.0.join("network");
    let passt = Passt::start(&path);
    let (spec, socket) = spec(&files, device("network", &path));
    let mut vm = start(spec);
    let connect = "busybox ip link set eth0 up; \
                   busybox ip address add 198.18.0.2/30 dev eth0";
    assert_eq!(ask(&socket, connect), "\nexit 0\n");

    // passt forwards connections to the gateway to the loopback interface of the host.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let answers = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut size = 0;
            let mut bytes = [0; 4096];
            while size < 1 << 20 {
                size += stream.read(&mut bytes).unwrap();
            }
            writeln!(stream, "received {size}").unwrap();
        }
    });
    let send = format!(
        "busybox dd if=/dev/zero bs=1M count=1 2>/dev/null | busybox nc -w 10 198.18.0.1 {port}"
    );
    let received = "received 1048576\n\nexit 0\n";
    assert_eq!(ask(&socket, &send), received);
    vm.act(Action::Pause).unwrap();
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(&socket, &send), received);

    // The network continues after a restart of passt, and in a restored guest.
    drop(passt);
    std::fs::remove_file(&path).unwrap();
    let passt = Passt::start(&path);
    assert_eq!(ask(&socket, &send), received);
    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, "vhost-user-passt-saved");
    vm.kill();
    drop((vm, passt));
    std::fs::remove_file(&path).unwrap();
    let _passt = Passt::start(&path);
    let mut vm = restore_with(&saved, json!({})).unwrap();
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(&socket, "echo alive"), "alive\n\nexit 0\n");
    drop(answers);
}
