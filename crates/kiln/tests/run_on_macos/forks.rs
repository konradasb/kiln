//! Tests of forks of a running VM.

use std::net::Ipv4Addr;
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::time::Duration;
use std::{fs, thread};

use kiln_lab_files::{run_program, wait_until};
use serde_json::Value;

use super::networks::{FROM_GUEST, FROM_HOST, Server, answer_of, has_gvproxy, request, serve};
use super::networks::{address_of_host, unused_port};
use super::shares::{processes, shared_directory};
use super::snapshots::{COMPARE, COUNT, FILL, assert_consecutive};
use super::{Host, is_confined, refusal};

/// The setting of a VM that can be forked.
const FORKABLE: &str = "--set=lifecycle.forkable=true";

impl Host {
    /// Starts a VM whose guest runs a shell and can be forked, and waits for the shell.
    pub(super) fn start_forkable(&self, arguments: &[&str]) {
        self.start_shell("web", &[&[FORKABLE], arguments].concat());
        self.wait_for("web", "Run /bin/sh as init process");
    }

    /// Returns the process of a VM.
    pub(super) fn process_of(&self, name: &str) -> i32 {
        let state: Value = serde_json::from_str(&self.output_of(&["inspect", name])).unwrap();
        let process = state["process"]["id"].as_i64().unwrap();
        process.try_into().unwrap()
    }

    /// Returns the processes that the process of a VM has forked.
    pub(super) fn helpers_of(&self, name: &str) -> Vec<String> {
        let process = self.process_of(name).to_string();
        let output = run_program(Command::new("pgrep").args(["-P", &process])).unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        output.lines().map(str::to_owned).collect()
    }

    /// Enters a command in the shell of a guest, and waits until its console has this text. The
    /// text must differ from that of the command, which the console shows too.
    pub(super) fn ask(&self, name: &str, command: &str, answer: &str) {
        let mut shell = self.console(name);
        shell.enter(command);
        self.wait_for(name, answer);
    }

    /// Stores a word in the memory and on the disk of a guest that runs a shell.
    fn store(&self, name: &str, word: &str) {
        let command = "busybox sync; echo stored $((0+1))";
        let command = format!("echo {word} >/file; word={word}; {command} {word}");
        self.ask(name, &command, &format!("stored 1 {word}"));
    }

    /// Asserts that a guest has this word in its memory and on its disk.
    fn assert_stored(&self, name: &str, word: &str) {
        // The pages of the file can be in the memory of the guest too.
        let command = "busybox mount -t proc none /proc; echo 3 >/proc/sys/vm/drop_caches; \
                       echo it has $word and $(busybox cat /file)";
        self.ask(name, command, &format!("it has {word} and {word}"));
    }
}

/// A guest with this number of vCPUs continues in its children, and is independent of them.
fn a_guest_is_forked_with(vcpus: u32) {
    let host = Host::new();
    host.start_forkable(&[&format!("--cpus={vcpus}")]);
    let mut shell = host.console("web");
    shell.enter(FILL);
    host.wait_for("web", "filled: ");
    shell.enter(COUNT);
    host.wait_for_count("web", 5);
    let names = host.output_of(&["fork", "--name=one", "--name=two", "web"]);
    assert_eq!(names, "one\ntwo\n");
    let forked_after = u64::try_from(host.counted("web").len()).unwrap();
    for name in ["web", "one", "two"] {
        host.wait_for_count(name, forked_after + 20);
        let counted = host.counted(name);
        assert_consecutive(&counted);
        assert!(name == "web" || counted[0] > 5, "{counted:?}");
    }

    for name in ["web", "one", "two"] {
        host.ask(name, COMPARE, "memory is 1ntact");
        host.store(name, name);
    }
    for name in ["web", "one", "two"] {
        host.assert_stored(name, name);
        host.ask(
            name,
            "echo online: $(busybox nproc)",
            &format!("online: {vcpus}"),
        );
    }

    // The end of the parent does not affect the children, which can be forked too.
    host.output_of(&["rm", "--force", "web"]);
    host.output_of(&["fork", "--name=three", "one"]);
    host.assert_stored("three", "one");
    host.store("three", "three");
    host.assert_stored("one", "one");
    host.assert_stored("two", "two");
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_guest_with_one_vcpu_is_forked() {
    a_guest_is_forked_with(1);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_guest_with_two_vcpus_is_forked() {
    a_guest_is_forked_with(2);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn children_are_confined_and_end_alone() {
    let host = Host::new();
    host.start_forkable(&[]);
    host.output_of(&["fork", "--paused", "--name=one", "--name=two", "web"]);
    assert_eq!(host.output_of(&["ps"]).matches("paused").count(), 2);
    for name in ["web", "one", "two"] {
        assert!(is_confined(host.process_of(name)), "{name}");
    }
    let helpers = |name: &str| host.helpers_of(name).len();
    assert_eq!(helpers("one"), 1);
    host.output_of(&["resume", "one"]);
    host.ask("one", "echo resumed $((0+1))", "resumed 1");
    host.output_of(&["rm", "--force", "one"]);
    assert_eq!(host.output_of(&["ps"]).lines().count(), 3);
    host.output_of(&["rm", "--force", "two"]);

    // A VM that is not forkable has no helper.
    host.start_shell("one", &[]);
    wait_until("the helper has ended", || helpers("one") == 0);
    let message = refusal(&run_program(&mut host.kiln(&["fork", "one"])).unwrap());
    assert!(message.contains("lifecycle.forkable = true"), "{message}");
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_vm_survives_the_loss_of_its_helper() {
    let host = Host::new();
    host.start_forkable(&[]);
    let helpers = host.helpers_of("web");
    assert_eq!(helpers.len(), 1);
    let killed = Command::new("kill").args(["-KILL", &helpers[0]]).status();
    assert!(killed.unwrap().success());
    for _ in 0..2 {
        let message = refusal(&run_program(&mut host.kiln(&["fork", "web"])).unwrap());
        assert!(message.contains("refused to fork the VM"), "{message}");
    }
    host.store("web", "alive");
    host.assert_stored("web", "alive");
    assert_eq!(host.output_of(&["ps"]).lines().count(), 2);
}

/// The parent and the child write to new files, and share the previous one.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn persistent_overlays_are_frozen() {
    let host = Host::new();
    fs::write(host.directory.join("base"), vec![b'b'; 1 << 20]).unwrap();
    host.start_forkable(&["--disk=path=base,overlay=overlay"]);
    let write = |name: &str, letter: char| {
        let command = format!(
            "busybox mount -t devtmpfs none /dev; busybox yes {letter}{letter}{letter} | \
             busybox dd of=/dev/vdb bs=4 count=1; busybox sync; echo written $((0+1)) {letter}"
        );
        host.ask(name, &command, &format!("written 1 {letter}"));
    };
    let read = |name: &str, content: &str| {
        let command = "echo 3 >/proc/sys/vm/drop_caches; \
                       echo the disk has $(busybox head -c 3 /dev/vdb)";
        host.ask(name, command, &format!("the disk has {content}"));
    };
    write("web", 'x');
    host.output_of(&["fork", "--name=one", "web"]);
    read("one", "xxx");
    let frozen = fs::read(host.directory.join("overlay")).unwrap();
    write("one", 'y');
    write("web", 'z');
    read("one", "yyy");
    read("web", "zzz");
    for file in ["overlay.1", "overlay.2"] {
        assert!(host.directory.join(file).exists(), "{file}");
    }
    assert!(fs::read(host.directory.join("overlay")).unwrap() == frozen);
    let base = fs::read(host.directory.join("base")).unwrap();
    assert!(base.iter().all(|byte| *byte == b'b'));
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn timers_continue_in_a_child() {
    let host = Host::new();
    host.start_forkable(&[]);
    let mut shell = host.console("web");
    shell.enter("busybox sleep 4; echo slept for $((2+2)) s");
    thread::sleep(Duration::from_secs(1));
    host.output_of(&["fork", "--name=one", "web"]);
    for name in ["web", "one"] {
        host.wait_for(name, "slept for 4 s");
    }
}

/// The memory of the child depends on a file that the parent has mapped.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_lazily_restored_guest_is_forked() {
    let host = Host::new();
    host.start_forkable(&[]);
    let mut shell = host.console("web");
    shell.enter(FILL);
    host.wait_for("web", "filled: ");
    host.output_of(&["snapshot", "create", "web", "snapshot"]);
    host.output_of(&["rm", "--force", "web"]);
    host.output_of(&["snapshot", "restore", "--load=lazy", "snapshot"]);
    host.output_of(&["fork", "--name=one", "web"]);
    host.output_of(&["rm", "--force", "web"]);
    host.ask("one", COMPARE, "memory is 1ntact");
    // A child can be saved, and its snapshot can be restored.
    host.store("one", "saved");
    host.output_of(&["snapshot", "create", "one", "second"]);
    host.output_of(&["snapshot", "restore", "--name=two", "second"]);
    host.assert_stored("two", "saved");
}

/// The disk, the pmem device, the vsock device and hotplug memory of a guest are in its children.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_guest_with_many_devices_is_forked() {
    let host = Host::new();
    fs::write(host.directory.join("pmem"), vec![b'p'; 2 << 20]).unwrap();
    let spec = "[lifecycle]\nhotplug = true\n[memory]\nmax = \"1GiB\"\n[cpu]\nmax = 2\n\
                [balloon]\n[[pmem]]\npath = \"pmem\"\nread_only = true\n";
    fs::write(host.directory.join("vm.toml"), spec).unwrap();
    host.start_forkable(&["-f", "vm.toml", "--vsock=socket=web.sock"]);
    host.output_of(&["resize", "web", "--memory=512MiB"]);
    host.output_of(&["fork", "--count=2", "web"]);
    for name in ["web-1", "web-2"] {
        host.store(name, name);
        let read = "busybox mount -t devtmpfs none /dev; \
                    echo pmem has $(busybox head -c 4 /dev/pmem0)";
        host.ask(name, read, "pmem has pppp");
        let state: Value = serde_json::from_str(&host.output_of(&["inspect", name])).unwrap();
        let socket = state["spec"]["vsock"]["socket"]
            .as_str()
            .unwrap()
            .to_owned();
        UnixStream::connect(host.directory.join(socket)).unwrap();
        host.output_of(&["resize", name, "--memory=768MiB"]);
    }
    host.assert_stored("web-1", "web-1");
    for name in ["web-1", "web-2"] {
        host.output_of(&["rm", "--force", name]);
    }
}

/// The guest keeps its open files in a shared directory, and the host can add another directory to
/// each child.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn children_use_shared_directories() {
    let host = Host::new();
    let (shared, share) = shared_directory(&host);
    let added = host.directory.join("added");
    fs::create_dir(&added).unwrap();
    fs::write(added.join("greeting"), "greetings\n").unwrap();
    host.start_forkable(&["--set=lifecycle.hotplug=true", &share]);
    host.ask(
        "web",
        "busybox mount -t virtiofs share0 /mnt; exec 5>>/mnt/open; echo mounted $((0+1))",
        "mounted 1",
    );
    host.output_of(&["fork", "--name=one", "--name=two", "web"]);
    // The children do not need the file server of their parent.
    host.output_of(&["rm", "--force", "web"]);
    for name in ["one", "two"] {
        let write = format!("echo {name} >&5; echo {name} >/mnt/of-{name}; echo wrote $((0+1))");
        host.ask(name, &write, "wrote 1");
        let content = fs::read_to_string(shared.join(format!("of-{name}"))).unwrap();
        assert_eq!(content.trim(), name);
        // Nothing coordinates the writes of the children to the same file.
        let open = fs::read_to_string(shared.join("open")).unwrap();
        assert!(open.ends_with(&format!("{name}\n")), "{open}");
    }

    for name in ["one", "two"] {
        let share = format!("--share=path={},read_only=true", added.display());
        let id = host.output_of(&["device", "add", name, &share]);
        let mount = format!(
            "busybox mkdir -p /tmp/added; until busybox mount -t virtiofs {} /tmp/added; do \
             busybox usleep 50000; done; echo the host sends $(busybox cat /tmp/added/greeting)",
            id.trim()
        );
        host.ask(name, &mount, "the host sends greetings");
        host.ask(
            name,
            "echo x >/tmp/added/x || echo refused $((0+1))",
            "refused 1",
        );
        host.output_of(&["rm", "--force", name]);
    }
    assert!(!added.join("x").exists());
    wait_until("all processes exit", || processes(&host).is_empty());
}

#[test]
#[ignore = "needs a Mac with the guest of the lab, and gvproxy"]
fn a_child_has_a_network_of_its_own() {
    if !has_gvproxy() {
        return;
    }
    let host = Host::new();
    let Some(address) = address_of_host() else {
        eprintln!("skipped: this Mac is not in a network");
        return;
    };
    let server = Server::start(Ipv4Addr::UNSPECIFIED);
    let [port, first, second] = [(); 3].map(|()| unused_port());
    host.start_forkable(&[&format!("--net=backend=user,ports={port}:80")]);
    let mut shell = host.console("web");
    shell.enter(&serve());
    let has_answer =
        |port| answer_of(Ipv4Addr::LOCALHOST, port).is_ok_and(|answer| answer.contains(FROM_GUEST));
    wait_until("the guest answers", || has_answer(port));
    let networks = format!("--net=net0=ports={first}:80,{second}:80");
    host.output_of(&["fork", "--name=one", "--name=two", &networks, "web"]);
    for port in [port, first, second] {
        wait_until("each guest answers", || has_answer(port));
    }
    host.ask(
        "one",
        &request(address, server.port),
        &format!("{FROM_HOST} over TCP"),
    );
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn no_child_remains_if_the_vm_is_killed_during_a_fork() {
    /// The time between the moments of two attempts. A fork takes about 40 ms.
    const STEP: Duration = Duration::from_millis(3);

    let host = Host::new();
    let mut failures = 0;
    for attempt in 0..20 {
        host.start_shell("web", &[FORKABLE]);
        let process = host.process_of("web").to_string();
        let mut fork = host.kiln(&["fork", "--name=one", "--name=two", "web"]);
        let fork = thread::spawn(move || run_program(&mut fork).unwrap());
        thread::sleep(STEP * attempt);
        let kill = Command::new("kill").args(["-9", &process]).status();
        assert!(kill.unwrap().success());
        if fork.join().unwrap().status.success() {
            host.output_of(&["rm", "--force", "one", "two"]);
        } else {
            failures += 1;
        }
        host.output_of(&["rm", "--force", "web"]);
        wait_until("all processes have ended", || processes(&host).is_empty());
        assert_eq!(host.output_of(&["ps"]).lines().count(), 1, "{attempt}");
    }
    assert!(failures > 0);
}
