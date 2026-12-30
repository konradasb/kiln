//! Tests of live migrations between two processes of a Mac.

use std::net::Ipv4Addr;

use kiln_lab_files::{run_program, wait_until};

use super::networks::{FROM_GUEST, FROM_HOST, Server, address_of_host, answer_of, has_gvproxy};
use super::networks::{request, serve, unused_port};
use super::snapshots::{COMPARE, COUNT, FILL, assert_consecutive};
use super::{Host, refusal};

impl Host {
    /// Starts a background process that waits for a VM with this name.
    fn wait_for_vm(&self, name: &str) {
        let printed = self.output_of(&["serve", "--detach", &format!("--name={name}")]);
        assert_eq!(printed, format!("{name}\n"));
    }

    /// Starts a VM whose guest has data in its memory and counts.
    fn start_counting(&self, arguments: &[&str]) {
        self.start_shell("web", arguments);
        self.wait_for("web", "Run /bin/sh as init process");
        self.ask("web", FILL, "filled: ");
        self.ask("web", COUNT, "count 1");
        self.wait_for_count("web", 5);
    }
}

/// The guest writes while its memory is copied, and moves on from its destination.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_running_guest_moves_twice() {
    let host = Host::new();
    host.start_counting(&["--cpus=2"]);
    // Rewrites 16 MiB of memory again and again, and reads each version twice.
    let write = "while true; do busybox dd if=/dev/urandom of=/mnt/busy bs=1M count=16 \
                 conv=notrunc 2>/dev/null; before=$(busybox md5sum /mnt/busy); \
                 after=$(busybox md5sum /mnt/busy); test \"$before\" = \"$after\" || \
                 echo a write is $((1))ost; done & echo writes $((0+1))";
    host.ask("web", write, "writes 1");
    let mut last = 0;
    for (source, destination) in [("web", "one"), ("one", "two")] {
        host.wait_for_vm(destination);
        let moved = host.output_of(&["migrate", source, destination]);
        assert_eq!(moved, format!("{destination}\n"));
        host.wait_for_count(destination, last + 20);
        let counted = host.counted(destination);
        assert_consecutive(&counted);
        assert!(counted[0] > last, "{counted:?}");
        last = *counted.last().unwrap();
        host.ask(destination, COMPARE, "memory is 1ntact");
        assert!(
            !host
                .output_of(&["logs", destination])
                .contains("a write is 1ost")
        );
        let mut gone = host.kiln(&["inspect", source]);
        assert!(!run_program(&mut gone).unwrap().status.success());
    }
}

/// The guest continues where it is if no process can receive it.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_guest_continues_after_a_failed_migration() {
    let host = Host::new();
    host.start_counting(&[]);
    host.start_shell("one", &[]);
    let mut migrate = host.kiln(&["migrate", "web", "one"]);
    let refused = refusal(&run_program(&mut migrate).unwrap());
    assert!(refused.contains("KILN-E"), "{refused}");
    let counted = host.counted("web").len();
    host.wait_for_count("web", u64::try_from(counted).unwrap() + 10);
    assert_consecutive(&host.counted("web"));
}

/// The destination starts its own network while that of the source still exists.
#[test]
#[ignore = "needs a Mac with the guest of the lab, and gvproxy"]
fn a_guest_has_a_network_at_its_destination() {
    if !has_gvproxy() {
        return;
    }
    let host = Host::new();
    let Some(address) = address_of_host() else {
        eprintln!("skipped: this Mac is not in a network");
        return;
    };
    let server = Server::start(Ipv4Addr::UNSPECIFIED);
    let [port, other] = [(); 2].map(|()| unused_port());
    host.start_shell("web", &[&format!("--net=backend=user,ports={port}:80")]);
    let mut shell = host.console("web");
    host.wait_for("web", "Run /bin/sh as init process");
    shell.enter(&serve());
    let has_answer =
        |port| answer_of(Ipv4Addr::LOCALHOST, port).is_ok_and(|answer| answer.contains(FROM_GUEST));
    wait_until("the guest answers", || has_answer(port));

    host.wait_for_vm("one");
    let network = format!("--net=net0=ports={other}:80");
    host.output_of(&["migrate", &network, "web", "one"]);
    wait_until("the guest answers at its destination", || has_answer(other));
    assert!(!has_answer(port));
    host.ask(
        "one",
        &request(address, server.port),
        &format!("{FROM_HOST} over TCP"),
    );
}
