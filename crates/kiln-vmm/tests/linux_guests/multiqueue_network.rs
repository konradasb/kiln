//! A network card with several queue pairs.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::thread;

use kiln_net::{Tap, TapError};
use kiln_spec::{MemoryLoad, NetworkSpec, SerialOutput, VsockSpec};
use kiln_vmm::{Action, Vm};

use crate::machine::spec_with_root;
use crate::network_namespace::{enter, ip};
use crate::snapshots::{Directory, restore, save_paused};
use crate::vsock::ask;

/// The number of vCPUs, and of queue pairs that Linux uses.
const VCPUS: u32 = 2;

/// The number of simultaneous connections. The host distributes them among the queues by their
/// ports, so that each queue almost certainly has one.
const CONNECTIONS: usize = 16;

/// The number of bytes in each direction of a connection.
const SIZE: usize = 1 << 20;

/// The guest returns the data of all connections.
const RETURN: &str = "for i in $(busybox seq 16); do \
    busybox nc 10.200.0.1 5000 -e busybox cat & done; wait";

/// Sends data to the guest over all connections, and checks what returns.
pub(crate) fn exchange(listener: &TcpListener, socket: &std::path::Path) {
    let data: Vec<u8> = (0..=250).cycle().take(SIZE).collect();
    thread::scope(|scope| {
        scope.spawn(|| ask(socket, RETURN));
        for _ in 0..CONNECTIONS {
            let (mut stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            let data = &data;
            scope.spawn(move || {
                writer.write_all(data).unwrap();
                writer.shutdown(Shutdown::Write).unwrap();
            });
            scope.spawn(move || {
                let mut received = Vec::with_capacity(SIZE);
                stream.read_to_end(&mut received).unwrap();
                assert!(received == *data, "{} bytes returned", received.len());
            });
        }
    });
}

/// Returns the number of interrupts of each receive queue.
fn received_interrupts(socket: &std::path::Path) -> Vec<u64> {
    // The entropy device has a queue `input`, without a number.
    let lines = ask(socket, "busybox grep -F input. /proc/interrupts");
    let counts = lines.lines().map(|line| {
        let fields = line.split_whitespace().skip(1);
        // The counts of the vCPUs come first.
        fields
            .map_while(|field| field.parse::<u64>().ok())
            .sum::<u64>()
    });
    counts.collect()
}

#[test]
#[ignore = "needs a lab host"]
fn linux_uses_a_queue_pair_for_each_vcpu() {
    enter();
    ip(&[
        "tuntap",
        "add",
        "tap0",
        "mode",
        "tap",
        "vnet_hdr",
        "multi_queue",
    ]);
    ip(&["address", "add", "10.200.0.1/24", "dev", "tap0"]);
    ip(&["link", "set", "tap0", "up"]);
    let listener = TcpListener::bind("10.200.0.1:5000").unwrap();
    let files = Directory::new("multiqueue-network");
    let socket = files.0.join("socket");
    let mut spec = spec_with_root();
    spec.cpu.count = VCPUS;
    spec.io.workers = VCPUS;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.networks.push(NetworkSpec {
        tap: Some("tap0".to_owned()),
        // More than vCPUs. The host must send no frames to the third queue.
        queues: VCPUS + 1,
        ..NetworkSpec::default()
    });
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    ask(
        &socket,
        "busybox ifconfig eth0 10.200.0.2 netmask 255.255.255.0 up",
    );
    let count = "busybox ls /sys/class/net/eth0/queues | busybox grep -c rx";
    let queues = ask(&socket, count);
    assert!(queues.starts_with(&format!("{VCPUS}\n")), "{queues}");
    exchange(&listener, &socket);
    let interrupts = received_interrupts(&socket);
    let used = interrupts.iter().filter(|count| **count > 0).count();
    assert_eq!(used, 2, "{interrupts:?}");

    // The kernel alone would let another VM take over some of the frames. Before Linux 6.10, it
    // does not report the queues in use.
    match Tap::open("tap0", 1) {
        Err(error) => assert!(matches!(error, TapError::InUse { .. }), "{error}"),
        Ok(_) => println!("the kernel does not report the queues in use"),
    }

    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, "multiqueue-network-saved");
    vm.kill();
    drop(vm);
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    exchange(&listener, &socket);
    vm.kill();
    drop(vm);

    // A VM with one queue pair can use the device too, and a device with one queue cannot serve a
    // card with several.
    assert_eq!(Tap::open("tap0", 1).unwrap().queue_count(), 1);
    ip(&["tuntap", "add", "tap1", "mode", "tap", "vnet_hdr"]);
    let error = Tap::open("tap1", 2).unwrap_err();
    assert!(matches!(error, TapError::OneQueue { .. }), "{error}");
}
