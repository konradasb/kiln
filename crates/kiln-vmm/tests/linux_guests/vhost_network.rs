//! A network card that the host kernel serves.

use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

use kiln_spec::{MemoryLoad, NetworkSpec, SerialOutput, VsockSpec};
use kiln_vmm::{Action, SavedVm, Vm, VmState};

use crate::incremental;
use crate::machine::spec_with_root;
use crate::multiqueue_network::exchange;
use crate::network_namespace::{enter, ip};
use crate::snapshots::{Directory, outcome, restore};
use crate::vsock::ask;

/// The number of vCPUs and queue pairs.
const VCPUS: u32 = 2;

/// The CPU time that the kernel certainly exceeds when it serves an exchange, and does not reach by
/// passing the queues back.
const LITTLE: Duration = Duration::from_millis(1);

/// Returns the CPU time of the threads of vhost-net in this process. No other test uses vhost-net.
fn kernel_time() -> Duration {
    let threads = fs::read_dir("/proc/self/task").unwrap();
    let times = threads.filter_map(|thread| {
        // A thread of another test can end at any time.
        let path = thread.ok()?.path();
        let name = fs::read_to_string(path.join("comm")).ok()?;
        let statistics = fs::read_to_string(path.join("schedstat")).ok()?;
        let nanoseconds = statistics.split(' ').next()?.parse().ok()?;
        // The kernel appends a thread ID. Kiln has threads with the name `vhost-user`.
        let id = name.trim_end().strip_prefix("vhost-")?;
        id.parse::<u32>().ok()?;
        Some(Duration::from_nanos(nanoseconds))
    });
    times.sum()
}

/// Exchanges data with the guest. Returns whether the kernel has served the network.
fn is_served_by_kernel(listener: &TcpListener, socket: &Path) -> bool {
    let before = kernel_time();
    exchange(listener, socket);
    kernel_time().saturating_sub(before) > LITTLE
}

/// Starts a VM whose network card is served by the kernel.
fn start(socket: &Path) -> Vm {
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
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    ask(
        socket,
        "busybox ifconfig eth0 10.200.0.2 netmask 255.255.255.0 up",
    );
    vm
}

#[test]
#[ignore = "needs a lab host"]
fn the_kernel_serves_a_guest_except_while_its_writes_matter() {
    enter();
    let tap = ["tuntap", "add", "tap0", "mode", "tap", "vnet_hdr"];
    ip(&[&tap[..], &["multi_queue"]].concat());
    ip(&["address", "add", "10.200.0.1/24", "dev", "tap0"]);
    ip(&["link", "set", "tap0", "up"]);
    let listener = TcpListener::bind("10.200.0.1:5000").unwrap();
    let files = Directory::new("vhost-network");
    let socket = files.0.join("socket");

    let mut vm = start(&socket);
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
