//! Tests of snapshots, restores and crash dumps.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::net::Ipv4Addr;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fs, thread};

use kiln_lab_files::{run_program, wait_until};

use serde_json::Value;

use super::networks::{FROM_GUEST, FROM_HOST, Server, answer_of, has_gvproxy, request, serve};
use super::networks::{address_of_host, unused_port};
use super::shares::shared_directory;
use super::{Foreground, Host, refusal};

/// The kernel parameters for a guest that runs only a shell.
pub(super) const SHELL: &str = "--extra-arguments=init=/bin/sh rw";

/// A command for the shell that writes increasing numbers to the console and to the disk.
pub(super) const COUNT: &str = "i=0; while true; do i=$((i+1)); echo $i >/count; echo count $i; \
                     busybox sleep 0.05; done &";

/// A command for the shell that fills 32 MiB of memory with random data, and prints its checksum.
pub(super) const FILL: &str = "busybox mount -t tmpfs none /mnt; \
                    busybox dd if=/dev/urandom of=/mnt/data bs=1M count=32; \
                    sum=$(busybox md5sum </mnt/data); echo filled: ${sum%% *}";

/// A command for the shell that sleeps for 6 s, and prints a line after 1 s. The timer of the
/// longer sleep certainly exists then.
pub(super) const SLEEP: &str = "busybox sleep 6 & busybox sleep 1; echo sleeping for $((5+1)) s; \
                     wait; echo slept for $((3+3)) s";

/// A command for the shell that compares the data with the checksum in a variable.
pub(super) const COMPARE: &str =
    "test \"$sum\" = \"$(busybox md5sum </mnt/data)\" && echo memory is $((1))ntact";

impl Host {
    /// Starts a background VM whose guest runs a shell.
    pub(super) fn start_shell(&self, name: &str, arguments: &[&str]) {
        let name = format!("--name={name}");
        let all = [&["--detach", &name, SHELL], arguments].concat();
        let started = run_program(&mut self.run(&all)).unwrap();
        assert!(started.status.success(), "{started:?}");
    }

    /// Attaches to the console of a VM.
    pub(super) fn console(&self, name: &str) -> Foreground {
        Foreground::start_with(self.kiln(&["console", name]), Stdio::piped())
    }

    /// Waits until the console log of a VM contains this text.
    pub(super) fn wait_for(&self, name: &str, text: &str) {
        wait_until(text, || self.output_of(&["logs", name]).contains(text));
    }

    /// Returns the numbers that the guest has counted.
    pub(super) fn counted(&self, name: &str) -> Vec<u64> {
        let log = self.output_of(&["logs", name]);
        // The last line can be incomplete, and the first one can follow the prompt of the shell.
        let lines = log
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'));
        lines
            .filter_map(|line| line.trim_end().rsplit_once("count ")?.1.parse().ok())
            .collect()
    }

    /// Waits until the guest has counted this far.
    pub(super) fn wait_for_count(&self, name: &str, count: u64) {
        wait_until("the guest counts", || {
            self.counted(name).last().is_some_and(|last| *last >= count)
        });
    }

    /// Returns a hash of each file of a snapshot.
    fn hashes(&self, snapshot: &str) -> BTreeMap<String, u64> {
        let files = fs::read_dir(self.directory.join(snapshot)).unwrap();
        files
            .map(|file| {
                let file = file.unwrap();
                let mut hasher = DefaultHasher::new();
                fs::read(file.path()).unwrap().hash(&mut hasher);
                (file.file_name().into_string().unwrap(), hasher.finish())
            })
            .collect()
    }
}

/// Asserts that a guest has counted without a gap.
pub(super) fn assert_consecutive(counted: &[u64]) {
    let has_gap = counted.windows(2).any(|pair| pair[1] != pair[0] + 1);
    assert!(!has_gap && !counted.is_empty(), "{counted:?}");
}

/// A guest with this number of vCPUs is saved, and continues in other VMs.
fn a_guest_continues_with(vcpus: u32) {
    let host = Host::new();
    host.start_shell("web", &[&format!("--cpus={vcpus}")]);
    let mut shell = host.console("web");
    host.wait_for("web", "Run /bin/sh as init process");
    shell.enter(FILL);
    host.wait_for("web", "filled: ");
    shell.enter(COUNT);
    host.wait_for_count("web", 5);
    host.output_of(&["snapshot", "create", "web", "snapshot"]);
    let hashes = host.hashes("snapshot");

    // The original continues, also after its snapshot has been restored twice.
    let saved_after = host.counted("web").len();
    for (name, load) in [("one", "--load=lazy"), ("two", "--load=eager")] {
        let name = format!("--name={name}");
        host.output_of(&["snapshot", "restore", &name, load, "snapshot"]);
    }
    let mut first = Vec::new();
    for name in ["web", "one", "two"] {
        host.wait_for_count(name, 5 + u64::try_from(saved_after).unwrap() + 20);
        let counted = host.counted(name);
        assert_consecutive(&counted);
        first.push(counted[0]);
    }
    assert_eq!(first[0], 1);
    assert_eq!(first[1], first[2]);
    assert!(first[1] > 5, "{first:?}");

    // Each guest has its own memory and its own disk.
    for name in ["one", "two"] {
        let mut shell = host.console(name);
        shell.enter(COMPARE);
        host.wait_for(name, "memory is 1ntact");
        shell.enter("busybox mount -t proc none /proc; echo online: $(busybox nproc)");
        host.wait_for(name, &format!("online: {vcpus}"));
        shell.enter(&format!(
            "echo {name} >/file; busybox dd if=/dev/zero of=/mnt/data count=1"
        ));
        shell
            .enter("busybox sync; echo 3 >/proc/sys/vm/drop_caches; echo has $(busybox cat /file)");
        host.wait_for(name, &format!("has {name}"));
    }
    assert_eq!(host.hashes("snapshot"), hashes);

    // A restored VM can be saved too.
    host.output_of(&["snapshot", "create", "one", "second"]);
    host.output_of(&["snapshot", "restore", "--name=three", "second"]);
    let mut shell = host.console("three");
    shell.enter("echo still has $(busybox cat /file)");
    host.wait_for("three", "still has one");
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_guest_with_one_vcpu_continues_after_a_restore() {
    a_guest_continues_with(1);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_guest_with_two_vcpus_continues_after_a_restore() {
    a_guest_continues_with(2);
}

/// The error names the feature, as for a new VM, and not a failed system call.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_restore_refuses_a_feature_that_macos_lacks() {
    let host = Host::new();
    host.start_shell("web", &[]);
    host.output_of(&["snapshot", "create", "web", "snapshot"]);
    let change = "--set=memory.huge_pages=reserved-2MiB";
    let mut restore = host.kiln(&["snapshot", "restore", "--name=other", change, "snapshot"]);
    let output = restore.output().unwrap();
    assert!(!output.status.success());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains("reserved huge pages"), "{message}");
}

/// The guest loses its memory in a reboot, and not that of the snapshot.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_lazily_restored_guest_can_reboot() {
    let host = Host::new();
    host.start_shell("web", &["--set=lifecycle.on_reboot=restart"]);
    host.wait_for("web", "Run /bin/sh as init process");
    let mut shell = host.console("web");
    shell.enter(FILL);
    host.wait_for("web", "filled: ");
    host.output_of(&["snapshot", "create", "web", "snapshot"]);
    let hashes = host.hashes("snapshot");
    host.output_of(&["rm", "--force", "web"]);
    host.output_of(&["snapshot", "restore", "snapshot"]);
    let mut shell = host.console("web");
    shell.enter("busybox reboot -f");
    host.wait_for("web", "Run /bin/sh as init process");
    shell.enter(FILL);
    host.wait_for("web", "filled: ");
    shell.enter(COMPARE);
    host.wait_for("web", "memory is 1ntact");
    assert_eq!(host.hashes("snapshot"), hashes);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn timers_and_clocks_continue_after_a_restore() {
    /// The time between the snapshot and the restore. The counter advances by it.
    const GAP: Duration = Duration::from_secs(4);
    let host = Host::new();
    host.start_shell("web", &[]);
    let mut shell = host.console("web");
    host.wait_for("web", "Run /bin/sh as init process");
    shell.enter(SLEEP);
    // The snapshot would otherwise not contain the sleep if the console is slow.
    host.wait_for("web", "sleeping for 6 s");
    host.output_of(&["snapshot", "create", "web", "snapshot"]);
    host.output_of(&["rm", "--force", "web"]);
    thread::sleep(GAP);
    host.output_of(&["snapshot", "restore", "snapshot"]);
    host.wait_for("web", "slept for 6 s");
    let mut shell = host.console("web");
    shell.enter("echo time: $(busybox date +%s)");
    host.wait_for("web", "time: 1");
    let log = host.output_of(&["logs", "web"]);
    let guest: u64 = log.rsplit_once("time: ").unwrap().1.trim()[..10]
        .parse()
        .unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    assert!(now.as_secs().abs_diff(guest) <= 3, "{guest} is not {now:?}");
}

#[test]
#[ignore = "needs a Mac with macOS 26"]
fn the_version_lists_the_kinds_of_snapshots() {
    let host = Host::new();
    let version = host.output_of(&["version", "--output=json"]);
    let version: Value = serde_json::from_str(&version).unwrap();
    let features = version["features"].as_array().unwrap();
    for feature in [
        "snapshot",
        "snapshot.disks",
        "snapshot.stream",
        "snapshot.panic",
        "snapshot.incremental",
    ] {
        assert!(features.contains(&feature.into()), "{feature}");
    }
    assert!(!features.contains(&"snapshot.memory-server".into()));
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_paused_vm_and_a_stream_can_be_saved() {
    let host = Host::new();
    host.start_shell("web", &[]);
    let mut shell = host.console("web");
    host.wait_for("web", "Run /bin/sh as init process");
    shell.enter(COUNT);
    host.wait_for_count("web", 3);
    host.output_of(&["pause", "web"]);
    let stream = fs::File::create(host.directory.join("stream")).unwrap();
    let mut save = host.kiln(&["snapshot", "create", "web", "-"]);
    assert!(
        save.stdout(stream)
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
    host.output_of(&["snapshot", "create", "web", "snapshot"]);
    assert!(host.output_of(&["ps"]).contains("paused"));
    let last = *host.counted("web").last().unwrap();

    let stream = fs::File::open(host.directory.join("stream")).unwrap();
    let mut receive = host.kiln(&["snapshot", "receive", "received"]);
    let received = run_program(receive.stdin(stream)).unwrap();
    assert!(received.status.success(), "{received:?}");
    for (name, snapshot) in [
        ("one", "snapshot"),
        ("two", "received"),
        ("three", "stream"),
    ] {
        host.output_of(&["snapshot", "restore", &format!("--name={name}"), snapshot]);
        host.wait_for_count(name, last + 3);
        let counted = host.counted(name);
        assert_consecutive(&counted);
        assert!(counted[0] <= last + 1, "{name}: {counted:?} after {last}");
        host.output_of(&["rm", "--force", name]);
    }
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_stream_can_pass_through_a_fifo() {
    let host = Host::new();
    host.start_shell("web", &[]);
    host.wait_for("web", "Run /bin/sh as init process");
    let path = host.directory.join("fifo");
    let created = Command::new("mkfifo").arg(&path).status().unwrap();
    assert!(created.success());
    let restore = host.kiln(&["snapshot", "restore", "--name=one", "fifo"]);
    let restore = Foreground::start(restore);
    let fifo = fs::File::options().write(true).open(&path).unwrap();
    let mut save = host.kiln(&["snapshot", "create", "web", "-"]);
    let saved = save.stdout(fifo).stderr(Stdio::null()).status().unwrap();
    assert!(saved.success());
    // It still has the FIFO open.
    drop(save);
    assert_eq!(restore.end().0, Some(0));
    assert!(host.output_of(&["ps"]).contains("one"));

    // The sender ends before the stream is complete.
    let restore = host.kiln(&["snapshot", "restore", "--name=two", "fifo"]);
    let restore = Foreground::start(restore);
    fs::write(&path, "KILN").unwrap();
    let (code, messages) = restore.end();
    assert_eq!(code, Some(1));
    assert!(messages.contains("KILN-E05"), "{messages}");
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_guest_that_panics_is_saved() {
    let host = Host::new();
    fs::create_dir(host.directory.join("snapshot")).unwrap();
    let crash = "--extra-arguments=init=/bin/sh -- -c \"busybox mount -t proc none /proc; \
                 echo c >/proc/sysrq-trigger\"";
    for target in ["panic_snapshot=snapshot", "panic_dump=dump"] {
        let target = format!("--set=lifecycle.{target}");
        let started = host
            .run(&["--detach", "--name=web", crash, &target])
            .status();
        assert!(started.unwrap().success());
        wait_until("the VM has crashed", || {
            host.output_of(&["ps"]).contains("stopped (crashed)")
        });
        host.output_of(&["rm", "--force", "web"]);
    }
    let dump = fs::read(host.directory.join("dump")).unwrap();
    assert!(dump.starts_with(b"\x7fELF"));
    // The restored guest continues after its panic.
    host.output_of(&["snapshot", "restore", "--name=one", "snapshot"]);
    host.wait_for("one", "Rebooting in");
}

/// The size, the vCPUs and the balloon of a guest have changed before the snapshot.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_resized_guest_can_be_saved() {
    let host = Host::new();
    let spec = "[lifecycle]\nhotplug = true\n[memory]\nmax = \"1GiB\"\n[cpu]\nmax = 2\n\
                [balloon]\n[vsock]\ncid = 5\n";
    fs::write(host.directory.join("vm.toml"), spec).unwrap();
    host.start_shell("web", &["-f", "vm.toml"]);
    host.wait_for("web", "Run /bin/sh as init process");
    host.output_of(&["resize", "web", "--memory=512MiB", "--cpus=2"]);
    host.output_of(&["balloon", "web", "--size=64MiB"]);
    let has_size = |name: &str, size: &str| {
        let line = format!("actual size {size}");
        let printed = host.output_of(&["balloon", name]);
        let words: Vec<_> = printed.split_whitespace().collect();
        words.join(" ").contains(&line)
    };
    wait_until("the balloon is full", || has_size("web", "64MiB"));
    host.output_of(&["snapshot", "create", "web", "snapshot"]);
    host.output_of(&[
        "snapshot",
        "restore",
        "--name=one",
        "--vsock=socket=one.sock",
        "snapshot",
    ]);
    assert!(has_size("one", "64MiB"));
    host.output_of(&["balloon", "one", "--size=0MiB"]);
    wait_until("the balloon is empty", || has_size("one", "0B"));
    host.output_of(&["resize", "one", "--memory=768MiB"]);
    let mut shell = host.console("one");
    shell.enter("busybox mount -t proc none /proc; busybox mount -t sysfs none /sys");
    shell.enter("echo 1 >/sys/devices/system/cpu/cpu1/online; echo online: $(busybox nproc)");
    host.wait_for("one", "online: 2");
    host.wait_for("one", "requested size: 0x20000000");
    host.output_of(&["snapshot", "create", "one", "second"]);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn an_unusable_snapshot_is_refused() {
    let host = Host::new();
    host.start_shell("web", &[]);
    host.wait_for("web", "Run /bin/sh as init process");
    host.output_of(&["snapshot", "create", "web", "snapshot"]);
    host.output_of(&["rm", "--force", "web"]);
    let restore = |arguments: &[&str]| {
        let all = [&["snapshot", "restore"], arguments, &["snapshot"]].concat();
        refusal(&run_program(&mut host.kiln(&all)).unwrap())
    };
    let message = restore(&["--memory-server=memory.sock"]);
    assert!(
        message.contains("memory servers require Linux"),
        "{message}"
    );

    let path = host.directory.join("snapshot/state");
    let state = fs::read(&path).unwrap();
    let mut damaged = state.clone();
    damaged[state.len() / 2] ^= 1;
    for invalid in [&damaged[..], &state[..state.len() / 2], b"", &[0; 4096]] {
        fs::write(&path, invalid).unwrap();
        let message = restore(&[]);
        assert!(message.contains("KILN-E05"), "{message}");
    }
    fs::write(&path, &state).unwrap();

    let memory = fs::File::options()
        .write(true)
        .open(host.directory.join("snapshot/memory"));
    let memory = memory.unwrap();
    let size = memory.metadata().unwrap().len();
    memory.set_len(size / 2).unwrap();
    for load in ["--load=lazy", "--load=eager"] {
        let message = restore(&[load]);
        assert!(message.contains("KILN-E05"), "{message}");
    }
    assert_eq!(host.output_of(&["ps"]).lines().count(), 1);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_restored_guest_uses_its_shared_directory() {
    let host = Host::new();
    let (shared, share) = shared_directory(&host);
    host.start_shell("web", &["--set=lifecycle.hotplug=true", &share]);
    host.wait_for("web", "Run /bin/sh as init process");
    let mut shell = host.console("web");
    shell.enter(
        "busybox mount -t virtiofs share0 /mnt; echo before >/mnt/file; exec 5</mnt/file; \
         echo mounted $((0+1))",
    );
    host.wait_for("web", "mounted 1");
    host.output_of(&["snapshot", "create", "web", "snapshot"]);
    host.output_of(&["rm", "--force", "web"]);
    for (name, load) in [("one", "--load=lazy"), ("two", "--load=eager")] {
        let name_option = format!("--name={name}");
        host.output_of(&["snapshot", "restore", &name_option, load, "snapshot"]);
        let mut shell = host.console(name);
        shell.enter(&format!(
            "echo {name} >/mnt/of-{name}; echo the file has $(busybox cat <&5)"
        ));
        host.wait_for(name, "the file has before");
        let content = fs::read_to_string(shared.join(format!("of-{name}"))).unwrap();
        assert_eq!(content.trim(), name);
        // The host can add a directory to the restored VM.
        let id = host.output_of(&["device", "add", name, &share]);
        assert_eq!(id.trim(), "share1");
        host.output_of(&["rm", "--force", name]);
    }
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_dump_contains_the_memory_of_a_running_guest() {
    let host = Host::new();
    host.start_shell("web", &[]);
    let mut shell = host.console("web");
    host.wait_for("web", "Run /bin/sh as init process");
    shell.enter(COUNT);
    host.wait_for_count("web", 3);
    host.output_of(&["dump", "web", "dump"]);
    let dump = fs::read(host.directory.join("dump")).unwrap();
    assert!(dump.starts_with(b"\x7fELF"));
    assert!(dump.len() > 256 << 20);
    // The description of the kernel, which a debugger needs.
    let release = b"OSRELEASE=6.";
    assert!(dump.windows(release.len()).any(|bytes| bytes == release));
    let last = *host.counted("web").last().unwrap();
    host.wait_for_count("web", last + 3);
    assert_consecutive(&host.counted("web"));
}

#[test]
#[ignore = "needs a Mac with the guest of the lab, and gvproxy"]
fn a_restored_guest_keeps_its_network() {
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
    host.output_of(&["snapshot", "create", "web", "snapshot"]);

    // The original keeps its network, and the second VM gets a new one with the same addresses.
    let network = format!("--net=net0=ports={other}:80");
    host.output_of(&["snapshot", "restore", "--name=one", &network, "snapshot"]);
    wait_until("the restored guest answers", || has_answer(other));
    assert!(has_answer(port));
    let mut shell = host.console("one");
    shell.enter(&request(address, server.port));
    host.wait_for("one", &format!("{FROM_HOST} over TCP"));
}
