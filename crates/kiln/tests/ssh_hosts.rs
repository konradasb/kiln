//! Tests of the commands for other hosts on a system without KVM, with a stand-in for `ssh` that
//! runs the command line on this computer.
//!
//! On the hosts, `kiln` is a shell script with recorded answers. Only the API is a real server,
//! with a simulated VM, and this test program acts as `kiln relay`. On Linux,
//! `background/ssh_hosts.rs` tests the same commands with real guests.
#![cfg(not(target_os = "linux"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::io::{self, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{env, fs, process};

use kiln_api::{SavingState, Server, SimulatedService, SnapshotFormats, Version};
use kiln_sdk::spec::VmSpec;
use kiln_sdk::{Client, CreateVm};
use kiln_ssh_hosts::RELAY_READY;
use serde_json::{Value, json};

/// The variable that makes this program a stand-in for a part of `kiln` on a host.
const ROLE: &str = "KILN_TEST_ROLE";

/// The time limit for everything in a test.
const PATIENCE: Duration = Duration::from_secs(10);

/// The stand-in for `ssh`. The words after `--` are the destination and the command line.
const SSH: &str = r#"#!/bin/sh
while [ "$1" != -- ]; do shift; done
host="$KILN_TEST_HOSTS/${2#root@}"
if [ ! -d "$host" ]; then
  echo "ssh: connect to host $2 port 22: Connection refused" >&2
  exit 255
fi
cd "$host" || exit
PATH="$host:$PATH" exec sh -c "$3"
"#;

/// The stand-in for `kiln` on a host. It records its command without the options of the log.
const KILN: &str = r#"#!/bin/sh
shift 4
echo "$*" >>commands
arguments="--exact stand_in_for_kiln --nocapture"
case "$*" in
  "relay --announce -- web")
    touch relay.$$
    KILN_TEST_ROLE=relay exec "$KILN_TEST_PROGRAM" $arguments ;;
  "inspect -- web")
    KILN_TEST_ROLE=inspect "$KILN_TEST_PROGRAM" $arguments >/dev/null
    cat vm.json ;;
  "ps --output json") cat vms.json ;;
  "host status") cat status.json ;;
  "metrics -- web") echo '# TYPE kiln_up gauge'; echo 'kiln_up{vm="web"} 1' ;;
  "pause -- web") ;;
  "stop "*) echo '{"message": "`web` was killed"}' >&2 ;;
  "start -- web broken")
    echo '{"message": "broken: no kernel", "code": "KILN-E0408", "fix": "run `kiln inspect`"}' >&2
    exit 1 ;;
  "run "*) for word; do echo "[$word]"; done; cat; exit 7 ;;
  "logs "*) echo "log of $*" ;;
  *) echo "{\"message\": \"unexpected: $*\", \"code\": \"KILN-E0302\"}" >&2; exit 4 ;;
esac
"#;

/// A user with the hosts `fra1`, which has the VM `web`, and `fra2`, which is not reachable.
struct User {
    directory: PathBuf,
    is_over: Arc<AtomicBool>,
    server: Option<JoinHandle<()>>,
}

impl User {
    /// Returns the user, who has not added the hosts yet.
    fn without_hosts() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("kiln-hosts-{}-{number}", process::id());
        let directory = env::temp_dir().join(name);
        let host = directory.join("hosts/fra1");
        fs::create_dir_all(&host).unwrap();
        fs::create_dir(directory.join("programs")).unwrap();
        write_program(&directory.join("programs/ssh"), SSH);
        write_program(&host.join("kiln"), KILN);

        let version = Version::new("1.2.3", &[], SnapshotFormats::default());
        let mut server = Server::bind(&host.join("api"), version).unwrap();
        let is_over = Arc::new(AtomicBool::new(false));
        let is_over_there = Arc::clone(&is_over);
        let server = thread::spawn(move || {
            let mut service = SimulatedService::default();
            while !is_over_there.load(Ordering::Relaxed) {
                server.serve(&mut service);
                if service.saving == SavingState::Writing {
                    service.saving = SavingState::Done;
                }
                thread::sleep(Duration::from_micros(200));
            }
        });
        let client = Client::new(host.join("api")).with_timeout(PATIENCE);
        let spec = json!({ "name": "web", "boot": { "kernel": "/vmlinux" } });
        let spec: VmSpec = serde_json::from_value(spec).unwrap();
        client.create(&CreateVm::new(spec).started()).unwrap();
        let vms = json!({ "vms": [client.vm("web").unwrap()] });
        fs::write(host.join("vms.json"), vms.to_string()).unwrap();
        let status = json!({
            "version": "1.2.3",
            "cpu": { "model": "N100", "count": 4, "free": 3.5 },
            "memory": { "total": "16GiB", "free": "8GiB" },
            "vms": { "total": 1, "running": 1 },
        });
        fs::write(host.join("status.json"), status.to_string()).unwrap();
        Self {
            directory,
            is_over,
            server: Some(server),
        }
    }

    fn new() -> Self {
        let user = Self::without_hosts();
        user.output_of(&["host", "add", "fra1", "root@fra1"]);
        user.output_of(&["host", "add", "fra2", "root@fra2"]);
        user
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kiln"));
        let path = env::var("PATH").unwrap();
        let programs = self.directory.join("programs");
        command
            .args(arguments)
            .env("PATH", format!("{}:{path}", programs.display()))
            .env("HOME", &self.directory)
            .env("XDG_CONFIG_HOME", self.directory.join("configuration"))
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("XDG_CACHE_HOME")
            .env("KILN_TEST_HOSTS", self.directory.join("hosts"))
            .env("KILN_TEST_PROGRAM", env::current_exe().unwrap())
            .current_dir(&self.directory)
            .stdin(Stdio::null());
        command
    }

    fn run(&self, arguments: &[&str]) -> Output {
        self.command(arguments).output().unwrap()
    }

    /// Runs a successful command, and returns its output.
    fn output_of(&self, arguments: &[&str]) -> String {
        let output = self.run(arguments);
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Runs a command that must fail with this exit code, and returns its messages.
    fn error_of(&self, arguments: &[&str], code: i32) -> String {
        let output = self.run(arguments);
        assert_eq!(
            output.status.code(),
            Some(code),
            "{arguments:?}: {output:?}"
        );
        String::from_utf8(output.stderr).unwrap()
    }

    /// Returns the commands that `fra1` has executed.
    fn commands(&self) -> Vec<String> {
        let commands = fs::read_to_string(self.directory.join("hosts/fra1/commands"));
        commands.unwrap().lines().map(str::to_owned).collect()
    }

    fn state(&self) -> String {
        let vm = self.output_of(&["inspect", "fra1/web"]);
        let vm: Value = serde_json::from_str(&vm).unwrap();
        vm["state"].as_str().unwrap().to_owned()
    }

    /// Waits until no connection to `fra1` exists. Each one has left a file with its process ID.
    fn wait_for_the_end_of_connections(&self) {
        let deadline = Instant::now() + PATIENCE;
        let files = fs::read_dir(self.directory.join("hosts/fra1")).unwrap();
        let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        let relays: Vec<_> = names
            .filter_map(|name| name.strip_prefix("relay.").map(str::to_owned))
            .collect();
        assert_ne!(relays, Vec::<String>::new());
        for id in relays {
            let exists = || {
                let signal = Command::new("kill").args(["-0", &id]).output();
                signal.unwrap().status.success()
            };
            while exists() {
                assert!(Instant::now() < deadline, "a connection remains");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

impl Drop for User {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Relaxed);
        self.server.take().unwrap().join().unwrap();
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// Writes an executable program.
fn write_program(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Acts as a part of `kiln` if the script [`KILN`] has started this program. The current directory
/// is that of the host.
#[test]
fn stand_in_for_kiln() {
    let Ok(role) = env::var(ROLE) else {
        return;
    };
    if role == "inspect" {
        let vm = Client::new("api").vm("web").unwrap();
        fs::write("vm.json", serde_json::to_string(&vm).unwrap()).unwrap();
        process::exit(0);
    }
    let mut output = fs::File::from(io::stdout().as_fd().try_clone_to_owned().unwrap());
    let mut api = UnixStream::connect("api").unwrap();
    writeln!(output, "\n{RELAY_READY}").unwrap();
    let mut sender = api.try_clone().unwrap();
    thread::spawn(move || {
        let mut input = fs::File::from(io::stdin().as_fd().try_clone_to_owned().unwrap());
        let _ = io::copy(&mut input, &mut sender);
        let _ = sender.shutdown(Shutdown::Write);
    });
    let _ = io::copy(&mut api, &mut output);
    process::exit(0);
}

#[test]
fn hosts_are_added_listed_and_removed() {
    let user = User::without_hosts();
    let list = user.run(&["host", "ls"]);
    assert!(list.status.success(), "{list:?}");
    user.output_of(&["host", "add", "fra1", "root@fra1"]);
    let file = user.directory.join("configuration/kiln/hosts.json");
    let list: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        list,
        json!({ "hosts": { "fra1": { "destination": "root@fra1" } } })
    );
    let table = user.output_of(&["host", "ls"]);
    let row = "fra1  root@fra1    ready  1.2.3    3.5/4      8.0GiB/16.0GiB  1 (1 running)  N100";
    assert!(table.contains(row), "{table}");

    user.output_of(&["host", "add", "fra2", "root@fra2"]);
    let output = user.run(&["host", "ls", "--output", "json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let list: Value = serde_json::from_slice(&output.stdout).unwrap();
    let states = [0, 1].map(|index| &list["hosts"][index]["state"]);
    assert_eq!(states, ["ready", "unreachable"]);
    let detail = list["hosts"][1]["problem"]["detail"].as_str().unwrap();
    assert!(detail.contains("Connection refused"), "{detail}");

    user.output_of(&["host", "rm", "fra1", "fra2"]);
    let error = user.error_of(&["inspect", "fra1/web"], 4);
    assert!(error.contains("KILN-E1006"), "{error}");
    fs::write(&file, "{").unwrap();
    let error = user.error_of(&["ps", "--all-hosts"], 2);
    assert!(error.contains("KILN-E1007"), "{error}");
}

#[test]
fn hostile_hosts_are_not_added() {
    let user = User::without_hosts();
    for destination in ["-oProxyCommand=id", "root@-v", "a;id", "$(id)"] {
        user.error_of(&["host", "add", "--", "fra1", destination], 2);
    }
    user.error_of(&["host", "add", "--", "-v", "fra1"], 2);
    assert!(
        !user
            .directory
            .join("configuration/kiln/hosts.json")
            .exists()
    );
}

#[test]
fn commands_use_a_vm_on_a_host() {
    let user = User::new();
    assert_eq!(user.state(), "running");
    user.output_of(&["pause", "fra1/web"]);
    // The stand-in only records the commands that Kiln on the host executes.
    assert!(user.commands().contains(&"pause -- web".to_owned()));
    user.output_of(&["resize", "fra1/web", "--memory", "2GiB"]);
    assert!(user.output_of(&["inspect", "fra1/web"]).contains("2GiB"));
    let metrics = user.output_of(&["metrics", "fra1/web"]);
    assert!(metrics.contains("kiln_up{vm=\"web\"} 1"), "{metrics}");
    assert!(user.output_of(&["console", "fra1/web"]).ends_with("hello "));
    user.wait_for_the_end_of_connections();

    // The VM has no vsock device, so the command has found the VM.
    fs::write(user.directory.join("file"), "").unwrap();
    let error = user.error_of(&["cp", "file", "fra1/web:/srv"], 1);
    assert!(error.contains("`fra1/web` has no vsock device"), "{error}");
    let error = user.error_of(&["exec", "fra1/web", "--", "true"], 125);
    assert!(error.contains("`fra1/web` has no vsock device"), "{error}");
    let error = user.error_of(&["inspect", "fra1/other"], 4);
    assert!(error.contains("on the host `fra1`"), "{error}");

    // The stream of the simulated VM is incomplete. The directory is on the client.
    let error = user.error_of(&["snapshot", "create", "fra1/web", "saved"], 1);
    assert!(error.contains("KILN-E0506"), "{error}");
    assert!(!user.directory.join("saved").exists());
}

#[test]
fn a_connection_ends_with_its_command() {
    let user = User::new();
    let mut command = user.command(&["events", "fra1/web"]);
    let mut events = command.stdout(Stdio::piped()).spawn().unwrap();
    let mut line = [0; 8];
    io::Read::read_exact(events.stdout.as_mut().unwrap(), &mut line).unwrap();
    // Without a chance to end the connection itself.
    events.kill().unwrap();
    events.wait().unwrap();
    user.wait_for_the_end_of_connections();
}

#[test]
fn a_path_with_a_colon_is_a_vm_only_if_the_host_exists() {
    let user = User::without_hosts();
    let error = user.error_of(&["cp", "fra1/web:/srv", "."], 2);
    assert!(error.contains("must be in a guest"), "{error}");
    user.output_of(&["host", "add", "fra1", "root@fra1"]);
    let error = user.error_of(&["cp", "fra1/web:/srv", "."], 1);
    assert!(error.contains("no vsock device"), "{error}");
    let error = user.error_of(&["cp", "./fra1/web:/srv", "."], 2);
    assert!(error.contains("must be in a guest"), "{error}");
}

#[test]
fn the_vms_of_several_hosts_are_changed_at_once() {
    let user = User::new();
    let arguments = ["stop", "--timeout", "5", "fra1/web", "fra2/a", "fra1/db"];
    let error = user.error_of(&arguments, 1);
    assert_eq!(user.commands(), ["stop --timeout=5 -- web db"]);
    assert!(error.contains("fra1: `web` was killed"), "{error}");
    assert!(
        error.contains("cannot connect to the host `fra2`"),
        "{error}"
    );

    let error = user.error_of(&["start", "fra1/web", "fra1/broken"], 1);
    assert!(
        error.contains("on the host `fra1`: broken: no kernel"),
        "{error}"
    );
    assert!(error.contains("`kiln --host fra1 inspect`"), "{error}");
    assert!(error.contains("KILN-E0408"), "{error}");
}

#[test]
fn an_unreachable_host_does_not_hide_the_others() {
    let user = User::new();
    let output = user.run(&["ps", "--all-hosts"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let table = String::from_utf8(output.stdout).unwrap();
    let rows: Vec<Vec<_>> = table
        .lines()
        .map(|row| row.split_whitespace().collect())
        .collect();
    assert_eq!(
        rows[0],
        ["HOST", "NAME", "STATE", "VCPUS", "MEMORY", "PROCESS"]
    );
    assert_eq!(rows[1][..3], ["fra1", "web", "running"]);
    assert_eq!(rows.len(), 2);
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("`fra2`") && error.contains("KILN-E1003"),
        "{error}"
    );

    let output = user.run(&["ps", "--all-hosts", "--output", "json"]);
    let list: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(list["vms"][0]["host"], "fra1");
    assert_eq!(list["vms"][0]["name"], "web");
    assert_eq!(list["failures"][0]["host"], "fra2");
    assert_eq!(list["failures"][0]["code"], "KILN-E1003");
}

#[test]
fn any_command_runs_on_a_host() {
    let user = User::new();
    let words = [
        "run",
        "--name",
        "a b",
        "$(touch hacked)",
        "'; touch hacked; '",
        "",
        "--host",
    ];
    let mut command = user.command(&[&["--host", "fra1"], &words[..]].concat());
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"input").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let expected = words.map(|word| format!("[{word}]\n")).concat() + "input";
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    assert!(!user.directory.join("hosts/fra1/hacked").exists());

    let logs = user.output_of(&["logs", "--follow", "fra1/web"]);
    assert_eq!(logs, "log of logs --follow -- web\n");
    user.error_of(&["--host", "fra2", "ps"], 255);
    let error = user.error_of(&["--host", "other", "ps"], 4);
    assert!(error.contains("KILN-E1006"), "{error}");
    let error = user.error_of(&["run", "alpine"], 2);
    assert!(error.contains("kiln --host HOST run"), "{error}");
}
