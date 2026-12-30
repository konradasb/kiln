//! Tests of network cards that the host kernel serves.

use std::fs;
use std::io::Read;
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::Command;

use kiln_lab_files::{earlier_releases, kiln_program, wait_until};
use nix::sched::{CloneFlags, unshare};
use serde_json::Value;

use crate::user::User;

/// The options for a VM with a network card on `tap0` that the host kernel serves.
const VHOST: [&str; 4] = [
    "run",
    "--detach",
    "--set=lifecycle.forkable=true",
    "--net=tap=tap0,vhost=true",
];

/// A guest script that greets each TCP client. It also configures a second network card, as soon as
/// the guest has one.
const GREET: &str = "busybox mount -t devtmpfs none /dev; \
     busybox ifconfig eth0 10.200.0.2 netmask 255.255.255.0 up; \
     busybox nc -lk -p 7000 -e busybox echo HELLO & echo READY; \
     until busybox ifconfig eth1 10.201.0.2 netmask 255.255.255.0 up 2>/dev/null; do \
     busybox usleep 20000; done; wait";

/// The address of the host for the first network card.
const HOST: &str = "10.200.0.1/24";

/// Runs `ip` in the network namespace of this thread.
fn ip(arguments: &str) {
    let status = Command::new("ip").args(arguments.split(' ')).status();
    assert!(status.unwrap().success(), "ip {arguments}");
}

/// Gives this thread and its child processes a private network namespace as their host, with these
/// tap devices. The guests must not detect that they have another device, so all have the same MAC
/// address.
pub(crate) fn enter_with_taps(names: &[&str]) {
    unshare(CloneFlags::CLONE_NEWNET).unwrap();
    for name in names {
        ip(&format!("tuntap add {name} mode tap vnet_hdr"));
        ip(&format!("link set {name} address 02:00:00:00:00:02 up"));
    }
}

/// Waits until the guest with this address greets, for which it has to send frames.
fn wait_for_greeting(address: &str) {
    let mut greeting = String::new();
    wait_until("a greeting", || {
        let stream = TcpStream::connect((address, 7000));
        stream.is_ok_and(|mut stream| stream.read_to_string(&mut greeting).is_ok())
    });
    assert_eq!(greeting, "HELLO\n");
}

/// Returns the number of connections of a VM process to vhost-net. A process closes a file that it
/// cannot connect.
fn connections(vm: &Value) -> usize {
    let files = fs::read_dir(format!("/proc/{}/fd", vm["process"]["id"])).unwrap();
    let targets = files.filter_map(|file| fs::read_link(file.ok()?.path()).ok());
    let device = PathBuf::from("/dev/vhost-net");
    targets.filter(|target| *target == device).count()
}

/// Returns whether the network cards of a VM have `vhost`, according to its process.
fn served_by_kernel(vm: &Value) -> Vec<bool> {
    let cards = vm["spec"]["networks"].as_array().unwrap().iter();
    cards.map(|card| card["vhost"] == true).collect()
}

#[test]
#[ignore = "needs a lab host"]
fn the_kernel_serves_a_child_and_an_added_card() {
    enter_with_taps(&["tap0", "tap1", "tap2"]);
    ip(&format!("address add {HOST} dev tap0"));
    let user = User::new();
    let how = [&VHOST[..], &["--set=lifecycle.hotplug=true"]].concat();
    user.run_script(&how, "web", GREET);
    user.wait_for_output("web", "\nREADY");
    wait_for_greeting("10.200.0.2");

    assert_eq!(user.kiln(&["fork", "--net=net0=tap1", "web"]), "web-1\n");
    let [parent, child] = ["web", "web-1"].map(|name| user.inspect(name));
    for vm in [&parent, &child] {
        assert_eq!((connections(vm), served_by_kernel(vm)), (1, vec![true]));
    }
    // The child has the address of its parent, so the host can reach only one of them.
    ip(&format!("address del {HOST} dev tap0"));
    ip(&format!("address add {HOST} dev tap1"));
    wait_for_greeting("10.200.0.2");

    let add = ["device", "add", "web", "--net=tap=tap2,vhost=true"];
    assert_eq!(user.kiln(&add), "net1\n");
    let parent = user.inspect("web");
    assert_eq!(
        (connections(&parent), served_by_kernel(&parent)),
        (2, vec![true, true])
    );
    ip("address add 10.201.0.1/24 dev tap2");
    wait_for_greeting("10.201.0.2");
    user.kiln(&["rm", "--force", "web", "web-1"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_of_an_earlier_release_can_be_forked() {
    enter_with_taps(&["tap0", "tap1"]);
    for release in earlier_releases() {
        println!("{}", release.display());
        ip(&format!("address add {HOST} dev tap0"));
        let mut user = User::with_program(release.join("kiln"));
        user.run_script(&VHOST, "web", GREET);
        user.wait_for_output("web", "\nREADY");
        wait_for_greeting("10.200.0.2");
        user.program = kiln_program();
        user.kiln(&["fork", "--net=net0=tap1", "web"]);
        ip(&format!("address del {HOST} dev tap0"));
        ip(&format!("address add {HOST} dev tap1"));
        wait_for_greeting("10.200.0.2");
        // Every release whose API has files for vhost-net also serves the child with them.
        let child = user.inspect("web-1");
        let expected = usize::from(served_by_kernel(&child)[0]);
        assert_eq!(connections(&child), expected);
        user.kiln(&["rm", "--force", "web", "web-1"]);
        user.expect_no_vms();
        ip(&format!("address del {HOST} dev tap1"));
    }
}
