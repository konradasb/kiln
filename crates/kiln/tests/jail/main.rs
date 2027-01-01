//! Integration tests of `kiln jail`. They check the restrictions of a jailed process from outside.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod added_pmem;
mod added_vhost_user;
mod automatic_networks;
mod commands;
mod metrics;
mod passed_disks;
mod setup;
mod snapshots;

use std::fs::File;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::{PermissionsExt, chown};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{fs, process, thread};

use kiln_lab_files::{
    LimitedReader, RunningProgram, host_device, kiln_program, lab_kernel, lab_root_disk, wait_until,
};
use kiln_test_files::{TestDirectory, unused_path};

use kiln_sdk::Client;
use nix::sched::{CloneFlags, unshare};
use serde_json::{Value, json};

/// The time limit for a response of the API.
const DEADLINE: Duration = Duration::from_secs(60);

/// A user ID that is not in use on any host.
const USER: u32 = 61_234;

/// The group ID of this user.
const GROUP: u32 = 61_235;

/// A root directory for a jail, with the guest files of the lab.
struct Root(TestDirectory);

impl Root {
    fn new() -> Self {
        let root = TestDirectory::new("jail");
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
        command.arg(&*self.0).arg("--user");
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
        // A mount in the directory would prevent the removal.
        let removed = fs::remove_dir_all(&self.0);
        assert!(removed.is_ok() || thread::panicking(), "{removed:?}");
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

/// A jailed process.
struct Jailed(RunningProgram);

impl Jailed {
    /// Starts the process, and waits for its API socket.
    fn start(root: &Root, command: &mut Command) -> Self {
        let mut jailed = Self(RunningProgram::start(command).unwrap());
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
        if let Some(error) = self.0.stderr.take() {
            let mut error = LimitedReader::new(error);
            error.read_to_string(&mut said).unwrap();
        }
        said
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
    let threads = fs::read_dir(format!("/proc/{}/task", jailed.0.id())).unwrap();
    for thread in threads {
        // A thread of the guest may still end.
        if let Ok(status) = fs::read_to_string(thread.unwrap().path().join("status")) {
            assert!(status.contains("\nSeccomp:\t2\n"), "{status}");
        }
    }
    let said = jailed.end();
    // The guest runs while its boot files are loaded, for which the jail has `/dev/userfaultfd`.
    assert!(!said.contains("the guest starts after the load"), "{said}");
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
