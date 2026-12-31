//! A network card that the host kernel serves.

use std::fs;
use std::io::pipe;
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use kiln_error_codes::ErrorCode;
use kiln_spec::{MemoryLoad, NetworkSpec, SerialOutput, VmSpec, VsockSpec};
use kiln_vmm::{
    Action, Child, ChildNetwork, ChildVsock, DeviceKind, HotplugError, SavedVm, Tap, VhostFile, Vm,
    VmState,
};
use rustix::process::{Pid, getpid};

use crate::confined_vm::{ConfinedVm, wait_for};
use crate::forks::{child, confine, end, no_console, uses};
use crate::hotplug::{hotplug_spec, start as start_confined};
use crate::incremental;
use crate::machine::spec_with_root;
use crate::multiqueue_network::exchange;
use crate::network_namespace::{enter, ip};
use crate::own_process::{fork, has_run_alone};
use crate::pmem::ext4;
use crate::pmem_hotplug::{LIST_IMAGES, NO_IMAGES, mount_new, unmount};
use crate::snapshots::{Directory, outcome, restore};
use crate::vsock::ask;

/// The number of vCPUs and queue pairs.
const VCPUS: u32 = 2;

/// The CPU time that the kernel certainly exceeds when it serves an exchange, and does not reach by
/// passing the queues back.
const LITTLE: Duration = Duration::from_millis(1);

/// Sets the address of the guest.
const SET_ADDRESS: &str = "busybox ifconfig eth0 10.200.0.2 netmask 255.255.255.0 up";

/// Returns the CPU time of the threads of vhost-net for a process. They belong to this process
/// since Linux 6.4, and are processes of the kernel before. All other tests with vhost-net run in
/// processes of their own.
fn kernel_time(process: Pid) -> Duration {
    let own = PathBuf::from(format!("/proc/{}/task", process.as_raw_nonzero()));
    let threads = [Path::new("/proc"), &own].map(|directory| fs::read_dir(directory).unwrap());
    let times = threads.into_iter().flatten().filter_map(|thread| {
        // A thread of another test can end at any time.
        let path = thread.ok()?.path();
        let name = fs::read_to_string(path.join("comm")).ok()?;
        let statistics = fs::read_to_string(path.join("schedstat")).ok()?;
        let nanoseconds = statistics.split(' ').next()?.parse().ok()?;
        // The kernel appends the ID of the thread that has opened the device. Kiln has threads with
        // the name `vhost-user`.
        let id = name.trim_end().strip_prefix("vhost-")?;
        id.parse::<u32>().ok()?;
        own.join(id).exists().then_some(())?;
        Some(Duration::from_nanos(nanoseconds))
    });
    times.sum()
}

/// Exchanges data with the guest of this process. Returns whether the kernel has served the
/// network.
fn is_served_by_kernel(listener: &TcpListener, socket: &Path) -> bool {
    is_served_for(getpid(), listener, socket)
}

/// Exchanges data with the guest of a process. Returns whether the kernel has served the network.
fn is_served_for(process: Pid, listener: &TcpListener, socket: &Path) -> bool {
    let before = kernel_time(process);
    exchange(listener, socket);
    kernel_time(process).saturating_sub(before) > LITTLE
}

/// Creates a tap device with several queues, whose MAC address is the same for all devices.
fn create_tap(name: &str) {
    let tap = ["tuntap", "add", name, "mode", "tap", "vnet_hdr"];
    ip(&[&tap[..], &["multi_queue"]].concat());
    ip(&["link", "set", name, "address", "02:00:00:00:00:02", "up"]);
}

/// Returns a VM whose network card is served by the kernel.
fn vhost_spec(socket: &Path) -> VmSpec {
    let mut spec = spec_with_root();
    spec.cpu.count = VCPUS;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.networks.push(NetworkSpec {
        tap: Some("tap0".to_owned()),
        queues: VCPUS,
        vhost: true,
        ..NetworkSpec::default()
    });
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..VsockSpec::default()
    });
    spec
}

/// Starts a VM, and sets the address of its guest.
fn start(spec: VmSpec, socket: &Path) -> Vm {
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    ask(socket, SET_ADDRESS);
    vm
}

#[test]
#[ignore = "needs a lab host"]
fn the_kernel_serves_a_guest_except_while_its_writes_matter() {
    enter();
    create_tap("tap0");
    ip(&["address", "add", "10.200.0.1/24", "dev", "tap0"]);
    let listener = TcpListener::bind("10.200.0.1:5000").unwrap();
    let files = Directory::new("vhost-network");
    let socket = files.0.join("socket");

    let mut vm = start(vhost_spec(&socket), &socket);
    assert!(is_served_by_kernel(&listener, &socket));
    assert_eq!(vm.activity().networks, []);

    // The guest runs during the copy, and the kernel continues afterwards.
    let saved = Directory::new("vhost-network-saved");
    vm.save(saved.files()).unwrap();
    assert_eq!(vm.state(), VmState::Running);
    exchange(&listener, &socket);
    outcome(&mut vm).unwrap();
    assert!(is_served_by_kernel(&listener, &socket));
    vm.kill();
    drop(vm);

    for (load, by_kernel) in [(MemoryLoad::Eager, true), (MemoryLoad::Lazy, false)] {
        let mut vm = restore(&saved, load);
        vm.act(Action::Resume).unwrap();
        exchange(&listener, &socket);
        // The files of a lazily restored VM stay mapped, and can become unreadable.
        let is_served = is_served_by_kernel(&listener, &socket);
        assert_eq!(is_served, by_kernel, "{load:?}");
        vm.kill();
    }

    let complete = SavedVm::open(&saved.0).unwrap();
    let parent = complete.description().id;
    let mut vm = incremental::restore_tracked(complete, &MemoryLoad::Eager.into());
    vm.act(Action::Resume).unwrap();
    assert!(!is_served_by_kernel(&listener, &socket));
    vm.act(Action::Pause).unwrap();
    let (later, _) = incremental::save(&mut vm, "vhost-network-changes", parent);
    vm.kill();
    drop(vm);
    let later = SavedVm::open(&later.0).unwrap();
    let later = later.with_parents(vec![saved.0.clone()]);
    let mut vm = incremental::restore_tracked(later, &MemoryLoad::Eager.into());
    vm.act(Action::Resume).unwrap();
    exchange(&listener, &socket);
    vm.kill();
}

#[test]
#[ignore = "needs a lab host"]
fn the_kernel_serves_a_child_over_connections_of_its_own() {
    if has_run_alone() {
        return;
    }
    enter();
    create_tap("tap0");
    create_tap("tap1");
    ip(&["address", "add", "10.200.0.1/24", "dev", "tap0"]);
    let listener = TcpListener::bind("10.200.0.1:5000").unwrap();
    let files = Directory::new("vhost-fork");
    let socket = files.0.join("socket");
    let mut spec = vhost_spec(&socket);
    spec.lifecycle.forkable = true;
    let mut vm = start(spec, &socket);
    assert!(is_served_by_kernel(&listener, &socket));

    // The client opens the files, because the process of the VM no longer can.
    let queue_count = usize::try_from(VCPUS).unwrap();
    let network = ChildNetwork::Tap {
        name: "tap1".to_owned(),
        tap: Tap::open("tap1", queue_count).unwrap(),
        vhost: (0..VCPUS).map(|_| VhostFile::open().unwrap()).collect(),
    };
    let socket = files.0.join("socket-of-child");
    let vsock = ChildVsock {
        listener: UnixListener::bind(&socket).unwrap(),
        path: socket.clone(),
        guest_cid: None,
    };
    let (end_reader, end_writer) = pipe().unwrap();
    let console = no_console();
    let forking = thread::spawn(move || {
        confine(&vm);
        let child = Child {
            console: None,
            networks: vec![network],
            vsock: Some(vsock),
            ..child("child", console, end_reader.into())
        };
        let forked = fork(&mut vm, vec![child], Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    });
    let (children, mut vm) = forking.join().unwrap();
    // A connection keeps the memory of its owner allocated, so no process may have one of another.
    let connections = |process| uses(process, "vhost-net").0;
    assert_eq!(connections(getpid()), queue_count);
    vm.kill();
    drop(vm);
    assert_eq!(connections(getpid()), 0);

    // The child has the network of its parent now.
    ip(&["link", "delete", "tap0"]);
    ip(&["address", "add", "10.200.0.1/24", "dev", "tap1"]);
    assert!(is_served_for(children[0], &listener, &socket));
    assert_eq!(connections(children[0]), queue_count);
    end(children, end_writer);
}

/// Adds a network card on `tap0`. With `files`, this passes a file of vhost-net.
fn add_card(vm: &ConfinedVm, files: bool) -> Result<(), HotplugError> {
    let network = ChildNetwork::Tap {
        name: "tap0".to_owned(),
        tap: Tap::open("tap0", 1).unwrap(),
        vhost: files
            .then(|| VhostFile::open().unwrap())
            .into_iter()
            .collect(),
    };
    let card = NetworkSpec {
        id: Some("extra".to_owned()),
        tap: Some("tap0".to_owned()),
        vhost: true,
        ..NetworkSpec::default()
    };
    vm.call(move |vm| vm.add_network(card, network))
}

#[test]
#[ignore = "needs a lab host"]
fn the_kernel_serves_a_card_that_a_running_guest_gets() {
    if has_run_alone() {
        return;
    }
    enter();
    create_tap("tap0");
    ip(&["address", "add", "10.200.0.1/24", "dev", "tap0"]);
    let listener = TcpListener::bind("10.200.0.1:5000").unwrap();
    let files = Directory::new("vhost-hotplug");
    let (mut spec, socket) = hotplug_spec(&files);
    spec.memory.track_changes = true;
    let vm = start_confined(spec);
    let has_card = "[ -e /sys/class/net/eth0 ] && echo yes || echo no";
    wait_for(&socket, has_card, "no");
    let refused = add_card(&vm, false).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::InvalidValue);

    add_card(&vm, true).unwrap();
    wait_for(&socket, has_card, "yes");
    ask(&socket, SET_ADDRESS);
    assert!(is_served_by_kernel(&listener, &socket));
    vm.call(|vm| vm.request_removal(DeviceKind::Network, "extra"))
        .unwrap();
    wait_for(&socket, has_card, "no");
    vm.wait_until_no_networks();

    // After the first snapshot, Kiln records all writes for the next one.
    let saved = Directory::new("vhost-hotplug-saved");
    let snapshot = saved.files();
    vm.call(|vm| vm.save(snapshot).unwrap());
    vm.wait_for_snapshot();
    add_card(&vm, true).unwrap();
    wait_for(&socket, has_card, "yes");
    ask(&socket, SET_ADDRESS);
    assert!(!is_served_by_kernel(&listener, &socket));
}

/// vhost-net has its own table of the guest memory, which must follow the pmem devices.
#[test]
#[ignore = "needs a lab host"]
fn the_kernel_serves_a_card_while_pmem_devices_come_and_go() {
    if has_run_alone() {
        return;
    }
    enter();
    create_tap("tap0");
    ip(&["address", "add", "10.200.0.1/24", "dev", "tap0"]);
    let listener = TcpListener::bind("10.200.0.1:5000").unwrap();
    let files = Directory::new("vhost-pmem");
    let image = ext4("vhost-pmem");
    let (mut spec, socket) = hotplug_spec(&files);
    spec.memory.track_changes = true;
    let vm = start_confined(spec);
    add_card(&vm, true).unwrap();
    wait_for(&socket, "ls -d /sys/class/net/eth0", "/sys/class/net/eth0");
    ask(&socket, SET_ADDRESS);
    for _ in 0..2 {
        vm.add_pmem_again("image", image.path());
        wait_for(&socket, &mount_new("m"), "mounted");
        assert!(is_served_by_kernel(&listener, &socket));
        assert_eq!(ask(&socket, &unmount("m")), "\nexit 0\n");
        vm.remove_pmem("image", &[]);
        wait_for(&socket, LIST_IMAGES, NO_IMAGES);
        assert!(is_served_by_kernel(&listener, &socket));
    }

    // The kernel does not serve the card after a snapshot, but could continue later.
    let saved = Directory::new("vhost-pmem-saved");
    let snapshot = saved.files();
    vm.call(|vm| vm.save(snapshot).unwrap());
    vm.wait_for_snapshot();
    vm.add_pmem("image", image.path(), false).unwrap();
    wait_for(&socket, &mount_new("m"), "mounted");
    exchange(&listener, &socket);
    assert_eq!(ask(&socket, &unmount("m")), "\nexit 0\n");
    vm.remove_pmem("image", &[]);
}
