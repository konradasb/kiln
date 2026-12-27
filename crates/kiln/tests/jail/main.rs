//! Integration tests of `kiln jail`. They check the restrictions of a jailed process from outside.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod automatic_networks;

use std::fs::File;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use kiln_lab_files::{host_device, kiln_program, lab_kernel, lab_root_disk};

use kiln_sdk::spec::SpecOverrides;
use kiln_sdk::{Client, CreateVm, SnapshotOptions};
use nix::sched::{CloneFlags, unshare};
use serde_json::{Value, json};

/// Maximum time to wait for any condition.
/// Guests under nested virtualization can take many seconds.
const DEADLINE: Duration = Duration::from_secs(60);

/// A user ID that is not in use on any host.
const USER: u32 = 61_234;

/// The group ID of this user.
const GROUP: u32 = 61_235;

/// A root directory for a jail, with the guest files of the lab.
struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!("kiln-jail-{}-{number}", process::id()));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        for (file, name) in [(lab_kernel(), "kernel"), (lab_root_disk(), "disk")] {
            let path = root.join(name);
            fs::copy(file, &path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o444)).unwrap();
        }
        Self(root)
    }

    /// Returns `kiln jail` with this root directory.
    fn jail(&self) -> Command {
        let mut command = Command::new(kiln_program());
        command.args(["--log", "debug", "jail", "--root"]);
        command.arg(&self.0).arg("--user");
        command.arg(format!("{USER}:{GROUP}"));
        command.stdin(Stdio::null());
        command
    }

    fn api(&self) -> PathBuf {
        self.0.join("run/api.sock")
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

/// A directory that must be empty at the end of the test.
struct Emptied(PathBuf);

impl Drop for Emptied {
    fn drop(&mut self) {
        let removed = fs::remove_dir(&self.0);
        // After a failed test, a second panic would hide the first one.
        assert!(removed.is_ok() || thread::panicking(), "{removed:?}");
    }
}

/// A jailed process. It is killed on drop.
struct Jailed(Child);

impl Jailed {
    /// Starts the process, and waits for its API socket.
    fn start(root: &Root, command: &mut Command) -> Self {
        let mut jailed = Self(command.spawn().unwrap());
        wait_until("it serves", || {
            assert_eq!(jailed.0.try_wait().unwrap(), None);
            root.api().exists()
        });
        jailed
    }

    /// Returns a file from the directory of the process in `/proc`.
    fn read(&self, file: &str) -> String {
        fs::read_to_string(format!("/proc/{}/{file}", self.0.id())).unwrap()
    }

    /// Returns the value of a line in `/proc/PID/status`.
    fn status(&self, name: &str) -> String {
        let status = self.read("status");
        let mut lines = status.lines();
        let line = lines.find_map(|line| line.strip_prefix(&format!("{name}:")));
        line.unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Returns the namespace of the process for a type of namespace.
    fn namespace(&self, kind: &str) -> PathBuf {
        fs::read_link(format!("/proc/{}/ns/{kind}", self.0.id())).unwrap()
    }

    /// Terminates the process, and returns its standard error.
    fn end(mut self) -> String {
        self.0.kill().unwrap();
        let mut said = String::new();
        if let Some(mut error) = self.0.stderr.take() {
            error.read_to_string(&mut said).unwrap();
        }
        said
    }
}

impl Drop for Jailed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().unwrap();
    }
}

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !condition() {
        assert!(Instant::now() < deadline, "not in time: {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

/// Sends a request on a new connection to the API, and returns the JSON document.
fn ask(socket: &Path, method: &str, path: &str, body: &str) -> Value {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.set_read_timeout(Some(DEADLINE)).unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: kiln\r\nConnection: close\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let (_, document) = answer.split_once("\r\n\r\n").unwrap();
    serde_json::from_str(document).unwrap()
}

/// Returns the request for a VM whose guest runs a script and then powers off.
fn request(script: &str) -> Value {
    json!({
        "spec": {
            "name": "web",
            "boot": {
                "kernel": "/kernel",
                "extra_arguments":
                    format!("init=/bin/sh -- -c \"{script}; busybox poweroff -f\""),
            },
            "memory": { "size": "256MiB" },
            "disks": [{ "path": "/disk", "read_only": true }],
            "serial": { "output": "none" },
        },
        "start": true,
    })
}

/// Returns the names of the threads of Kiln in a process with long scheduler time slices.
fn threads_with_long_time_slices(process: u32) -> Vec<String> {
    let threads = fs::read_dir(format!("/proc/{process}/task")).unwrap();
    let is_long = |schedule: String| {
        let line = schedule.lines().find(|line| line.starts_with("se.slice"));
        let nanoseconds = line.unwrap().rsplit(' ').next().unwrap();
        Duration::from_nanos(nanoseconds.parse().unwrap()) >= Duration::from_millis(12)
    };
    let mut names: Vec<_> = threads
        .map(|thread| thread.unwrap().path())
        // A thread may end in the meantime.
        .filter(|thread| fs::read_to_string(thread.join("sched")).is_ok_and(is_long))
        .filter_map(|thread| fs::read_to_string(thread.join("comm")).ok())
        .map(|name| name.trim_end().to_owned())
        // KVM starts this thread from a vCPU thread. It hardly ever runs (decision 0035).
        .filter(|name| !name.starts_with("kvm-nx-lpage"))
        .collect();
    names.sort();
    names
}

/// Boots a VM, and waits until its guest has powered off.
fn boot_until_power_off(root: &Root, request: &Value) {
    let vm = ask(&root.api(), "POST", "/v1/vms", &request.to_string());
    assert_eq!(vm["state"], "running", "{vm}");
    let mut vm = Value::Null;
    wait_until("the guest turns the VM off", || {
        vm = ask(&root.api(), "GET", "/v1/vms/web", "");
        assert!(vm["state"].is_string(), "{vm}");
        vm["state"] == "stopped"
    });
    assert_eq!(vm["stop"]["reason"], "powered-off", "{vm}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_jailed_vm_has_long_time_slices_only_during_the_boot() {
    let root = Root::new();
    let jailed = Jailed::start(&root, &mut root.jail());
    let long = || threads_with_long_time_slices(jailed.0.id());
    // The threads for the boot wait for a VM.
    wait_until("the threads are prepared", || long() == ["loader", "vcpu0"]);
    let request = request("while true; do busybox sleep 1; done").to_string();
    let vm = ask(&root.api(), "POST", "/v1/vms", &request);
    assert_eq!(vm["state"], "running", "{vm}");
    wait_until("the guest has booted", || long().is_empty());
    let vm = ask(&root.api(), "GET", "/v1/vms/web", "");
    assert_eq!(vm["state"], "running", "{vm}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_jailed_vm_has_no_privileges_and_sees_only_its_root() {
    let root = Root::new();
    let mut command = root.jail();
    command.stderr(Stdio::piped());
    let jailed = Jailed::start(&root, &mut command);

    // The process ID is unchanged, but the user is not.
    let ids = |id| format!("{id} {id} {id} {id}");
    assert_eq!(jailed.status("Name"), "kiln");
    assert_eq!(jailed.status("Uid"), ids(USER));
    assert_eq!(jailed.status("Gid"), ids(GROUP));
    assert_eq!(jailed.status("Groups"), "");
    for capabilities in ["CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"] {
        assert_eq!(
            jailed.status(capabilities),
            "0000000000000000",
            "{capabilities}"
        );
    }
    assert_eq!(jailed.status("NoNewPrivs"), "1");
    for kind in ["mnt", "net", "ipc", "uts"] {
        let own = fs::read_link(format!("/proc/self/ns/{kind}")).unwrap();
        assert_ne!(jailed.namespace(kind), own, "{kind}");
    }
    let limits = jailed.read("limits");
    let limit = |name: &str| {
        let line = limits.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap().split_whitespace().next().unwrap().to_owned()
    };
    assert_eq!(limit("Max open files"), "2048");
    assert_eq!(limit("Max core file size"), "0");
    // The mount namespace contains only the root directory of the jail, and a process file system
    // that shows no other process and no other files of the kernel.
    let mounts = jailed.read("mountinfo");
    let [_, processes] = mounts.lines().collect::<Vec<_>>()[..] else {
        unreachable!("{mounts}");
    };
    for part in [
        " / /proc ro,nosuid,nodev,noexec,",
        "hidepid=ptraceable",
        "subset=pid",
    ] {
        assert!(processes.contains(part), "{processes}");
    }
    let of_kernel = format!("/proc/{}/root/proc/meminfo", jailed.0.id());
    assert!(!Path::new(&of_kernel).exists());

    let vm = ask(&root.api(), "GET", "/v1/vms", "");
    assert_eq!(vm["vms"], json!([]));
    // The API reports that the process cannot provide a feature with more privileges.
    let version = ask(&root.api(), "GET", "/v1/version", "");
    let features = version["features"].as_array().unwrap();
    assert!(features.contains(&json!("disk")), "{version}");
    assert!(features.contains(&json!("confinement.paths")), "{version}");
    assert!(!features.contains(&json!("network.automatic")), "{version}");
    assert!(!features.contains(&json!("jail")), "{version}");
    boot_until_power_off(&root, &request("true"));
    let vm = ask(&root.api(), "GET", "/v1/vms/web", "");
    assert_eq!(vm["process"]["id"], jailed.0.id());
    // All threads have a seccomp filter.
    assert_eq!(jailed.status("Seccomp"), "2");
    let said = jailed.end();
    assert!(!said.contains("only when all is loaded"), "{said}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_jailed_vm_exports_its_spans_to_a_file() {
    let root = Root::new();
    let spans = root.0.join("spans");
    File::create(&spans).unwrap();
    chown(&spans, Some(USER), Some(GROUP)).unwrap();
    let mut command = root.jail();
    // The path is that in the jail.
    command.env("OTEL_EXPORTER_OTLP_ENDPOINT", "file:///spans");
    let _jailed = Jailed::start(&root, &mut command);
    boot_until_power_off(&root, &request("true"));
    wait_until("the spans are exported", || {
        let spans = fs::read_to_string(&spans).unwrap();
        ["\"POST /v1/vms\"", "\"vm.create\"", "\"boot_files.load\""]
            .iter()
            .all(|name| spans.contains(name))
    });
}

#[test]
#[ignore = "needs a lab host"]
fn a_jail_has_the_configured_network_and_control_group() {
    unshare(CloneFlags::CLONE_NEWNET).unwrap();
    let ip = |arguments: &str| {
        let status = Command::new("ip").args(arguments.split(' ')).status();
        assert!(status.unwrap().success(), "ip {arguments}");
    };
    ip(&format!("tuntap add tap0 mode tap vnet_hdr user {USER}"));
    ip("link set tap0 up");
    let namespace = format!("/proc/self/task/{}/ns/net", rustix::thread::gettid());
    let namespace = namespace.replace("self", &process::id().to_string());
    let group = format!("kiln-test-{}", process::id());
    let group_directory = Emptied(Path::new("/sys/fs/cgroup").join(&group));
    let own_group = Emptied(group_directory.0.join("web"));

    let root = Root::new();
    let mut command = root.jail();
    command.args(["--network-namespace", &namespace]);
    command.args(["--cgroup", &format!("{group}/web")]);
    command.args(["--cgroup-limit", "memory.max=1G"]);
    command.args(["--cgroup-limit", "pids.max=64"]);
    let jailed = Jailed::start(&root, &mut command);
    assert_eq!(jailed.namespace("net"), fs::read_link(&namespace).unwrap());
    assert_eq!(jailed.read("cgroup").trim(), format!("0::/{group}/web"));
    let limit = |file| fs::read_to_string(own_group.0.join(file)).unwrap();
    assert_eq!(limit("memory.max").trim(), (1_u64 << 30).to_string());
    assert_eq!(limit("pids.max").trim(), "64");

    let mut request = request("busybox ifconfig eth0 up");
    request["spec"]["networks"] = json!([{ "tap": "tap0", "vhost": true }]);
    boot_until_power_off(&root, &request);
}

#[test]
#[ignore = "needs a lab host"]
fn a_jailed_vm_uses_a_userspace_network_outside_the_jail() {
    let root = Root::new();
    let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let published = free.local_addr().unwrap();
    drop(free);
    let socket = root.0.join("passt.sock");
    // passt runs in the background, and exits when Kiln closes the connection.
    let options = format!(
        "--quiet --one-off --ipv4-only --no-map-gw --address 198.18.0.2 --netmask 30 \
         --gateway 198.18.0.1 --mtu 65520 --dns-forward 198.18.0.1 --tcp-ports 127.0.0.1/{}:7000",
        published.port()
    );
    let mut passt = Command::new("passt");
    let passt = passt.args(options.split(' ')).arg("--socket").arg(&socket);
    assert!(passt.status().unwrap().success());
    chown(&socket, Some(USER), Some(GROUP)).unwrap();

    let jailed = Jailed::start(&root, &mut root.jail());
    let mut request = request("while true; do busybox nc -l -p 7000 -e echo FROM-GUEST; done");
    request["spec"]["networks"] = json!([{ "backend": "user", "socket": "/passt.sock" }]);
    let vm = ask(&root.api(), "POST", "/v1/vms", &request.to_string());
    assert_eq!(vm["state"], "running", "{vm}");
    // Connections hang if passt accepts them before the guest has booted.
    wait_until("the guest answers", || {
        let Ok(mut stream) = TcpStream::connect(published) else {
            return false;
        };
        let timeout = Some(Duration::from_millis(500));
        stream.set_read_timeout(timeout).unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).is_ok() && text == "FROM-GUEST\n"
    });
    jailed.end();
    wait_until("the exit of passt", || TcpListener::bind(published).is_ok());
}

/// By default, the signal for this condition terminates the process.
#[test]
#[ignore = "needs a lab host"]
fn a_jailed_vm_continues_when_its_console_file_is_full() {
    let root = Root::new();
    let jailed = Jailed::start(&root, root.jail().args(["--file-size", "4KiB"]));
    let mut request = request("busybox seq 2000");
    request["spec"]["serial"] = json!({ "output": "file", "path": "/run/console.log" });
    boot_until_power_off(&root, &request);
    let console = fs::metadata(root.0.join("run/console.log")).unwrap();
    assert_eq!(console.len(), 4096);
    drop(jailed);
}

/// Uses the first device that is bound to `vfio-pci`, and passes without a check if the host has
/// none.
#[test]
#[ignore = "needs a lab host"]
fn a_jailed_vm_uses_a_pci_device_of_the_host() {
    let Some(device) = host_device() else {
        eprintln!("skipped: no PCI device of this host is bound to vfio-pci");
        return;
    };
    let address = &device.address;
    let identity = |file| fs::read_to_string(format!("/sys/bus/pci/devices/{address}/{file}"));
    let root = Root::new();
    let jailed = Jailed::start(&root, root.jail().args(["--host-device", address]));
    let script = "busybox mount -t sysfs s /sys; cat /sys/bus/pci/devices/*/device";
    let mut request = request(script);
    request["spec"]["serial"] = json!({ "output": "file", "path": "/run/console.log" });
    request["spec"]["host_devices"] = json!([{ "address": address }]);
    boot_until_power_off(&root, &request);
    let console = fs::read_to_string(root.0.join("run/console.log")).unwrap();
    assert!(
        console.contains(identity("device").unwrap().trim()),
        "{console}"
    );
    // The entries for the device exist only in the mount namespace of the jail.
    for directory in ["sys", "dev/vfio"] {
        let mut left = fs::read_dir(root.0.join(directory)).unwrap();
        assert!(left.next().is_none(), "{directory}");
    }
    drop(jailed);
}

/// The jailed process has no access to either path.
#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_of_a_jailed_vm_uses_files_of_the_client() {
    let root = Root::new();
    let snapshot = env::temp_dir().join(format!("kiln-jailed-snapshot-{}", process::id()));
    let jailed = Jailed::start(&root, &mut root.jail());
    // The guest must still run at the end of the snapshot, also on a slow host.
    let body = request("busybox sleep 5").to_string();
    let vm = ask(&root.api(), "POST", "/v1/vms", &body);
    assert_eq!(vm["state"], "running", "{vm}");
    let saved =
        Client::new(root.api()).create_snapshot("web", &snapshot, &SnapshotOptions::default());
    drop(jailed);
    let other = Root::new();
    if saved.is_ok() {
        fs::rename(&snapshot, other.0.join("snapshot")).unwrap();
    }
    saved.unwrap();
    restore_from_outside(&other.0.join("snapshot"));
    let directory = other.0.join("snapshot");
    for path in [
        &directory,
        &directory.join("state"),
        &directory.join("memory"),
    ] {
        chown(path, Some(USER), Some(GROUP)).unwrap();
    }
    let _jailed = Jailed::start(&other, &mut other.jail());
    let request = json!({ "snapshot": { "path": "/snapshot" }, "start": true });
    let vm = ask(&other.api(), "POST", "/v1/vms", &request.to_string());
    assert_eq!(vm["state"], "running", "{vm}");
    // The process reads its own page table for this, from the process file system of the jail.
    let client = Client::new(other.api());
    client.record_working_set("web", &directory).unwrap();
    assert!(directory.join("working-set").exists());
    wait_until("the guest powers off", || {
        ask(&other.api(), "GET", "/v1/vms/web", "")["state"] == "stopped"
    });
}

/// Restores a snapshot in a jail that does not contain it. The jailed user may read its files, but
/// cannot reach the directory by its path.
fn restore_from_outside(snapshot: &Path) {
    let private = env::temp_dir().join(format!("kiln-private-{}", process::id()));
    fs::create_dir(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    let copy = private.join("snapshot");
    fs::create_dir(&copy).unwrap();
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o755)).unwrap();
    for name in ["state", "memory"] {
        fs::copy(snapshot.join(name), copy.join(name)).unwrap();
        fs::set_permissions(copy.join(name), fs::Permissions::from_mode(0o444)).unwrap();
    }
    let root = Root::new();
    let _jailed = Jailed::start(&root, &mut root.jail());
    let directory = File::open(&copy).unwrap();
    let path = format!("/dev/fd/{}", directory.as_raw_fd());
    let client = Client::new(root.api());
    let vm = client.create(&CreateVm::from_snapshot(path, SpecOverrides::default()).started());
    fs::remove_dir_all(&private).unwrap();
    vm.unwrap();
    wait_until("the guest powers off", || {
        ask(&root.api(), "GET", "/v1/vms/web", "")["state"] == "stopped"
    });
}

#[test]
#[ignore = "needs a lab host"]
fn a_jailed_vm_shares_a_directory_in_its_root() {
    let root = Root::new();
    let shared = root.0.join("shared");
    fs::create_dir(&shared).unwrap();
    chown(&shared, Some(USER), Some(GROUP)).unwrap();
    let _jailed = Jailed::start(&root, &mut root.jail());
    let script = "busybox mount -t virtiofs share0 /mnt; echo guest >/mnt/file";
    let mut request = request(script);
    request["spec"]["shares"] = json!([{ "path": "/shared" }]);
    boot_until_power_off(&root, &request);
    let written = fs::read_to_string(shared.join("file")).unwrap();
    assert_eq!(written, "guest\n");
}

/// A compromised VM could leave links for the next process in the same directory.
#[test]
#[ignore = "needs a lab host"]
fn links_in_the_root_directory_do_not_leave_the_jail() {
    let root = Root::new();
    let outside = env::temp_dir().join(format!("kiln-outside-{}", process::id()));
    fs::create_dir(&outside).unwrap();
    let outside = Emptied(outside);
    let owner = fs::metadata(&outside.0).unwrap().uid();
    symlink(&outside.0, root.0.join("run")).unwrap();
    let Output { status, stderr, .. } = root.jail().output().unwrap();
    let error = String::from_utf8(stderr).unwrap();
    assert_eq!(status.code(), Some(3), "{error}");
    // The link still exists, but its target does not exist in the jail.
    assert!(error.contains("/run/api.sock"), "{error}");
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 0);
    assert_eq!(fs::metadata(&outside.0).unwrap().uid(), owner);
}

#[test]
#[ignore = "needs a lab host"]
fn existing_files_in_the_root_directory_remain() {
    let root = Root::new();
    for directory in ["dev", "run"] {
        fs::create_dir(root.0.join(directory)).unwrap();
    }
    chown(root.0.join("run"), Some(USER), Some(GROUP)).unwrap();
    fs::write(root.0.join("dev/kvm"), "not KVM").unwrap();
    let jailed = Jailed::start(&root, &mut root.jail());
    assert_eq!(
        fs::read_to_string(root.0.join("dev/kvm")).unwrap(),
        "not KVM"
    );
    let problem = ask(&root.api(), "POST", "/v1/vms", &request("true").to_string());
    assert_eq!(problem["code"], "KILN-E0101", "{problem}");
    drop(jailed);
}

#[test]
#[ignore = "needs a lab host"]
fn a_failed_jail_setup_has_a_distinct_exit_code() {
    let root = Root::new();
    let refusal = |arguments: &[&str]| {
        let output = root.jail().args(arguments).output().unwrap();
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    for (arguments, code) in [
        (&["--network-namespace", "/nowhere"][..], "KILN-E0804"),
        (&["--cgroup", "../web"], "KILN-E0803"),
        (&["--open-files", "18446744073709551614"], "KILN-E0805"),
    ] {
        let error = refusal(arguments);
        assert!(error.contains(code), "{error}");
    }
    let mut nowhere = Command::new(kiln_program());
    nowhere.args(["jail", "--root", "/nowhere", "--user", "1000"]);
    let error = String::from_utf8(nowhere.output().unwrap().stderr).unwrap();
    assert!(error.contains("KILN-E0802"), "{error}");
    let mut root_itself = Command::new(kiln_program());
    root_itself.args(["jail", "--root", "/", "--user", "0"]);
    assert_eq!(root_itself.output().unwrap().status.code(), Some(2));
}
