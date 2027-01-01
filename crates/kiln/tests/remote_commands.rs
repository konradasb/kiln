//! Tests of the commands for remote VMs, with a simulated VM behind `kiln expose` or behind
//! a simulated gateway with access tokens.
//!
//! On Linux, `expose.rs` tests the same commands with real guests.
#![cfg(not(target_os = "linux"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::net::Ipv4Addr;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use kiln_api::{SavingState, Server, SimulatedService, SnapshotFormats, Version};
use kiln_lab_files::{LimitedReader, RunningProgram, end_of, result_of, run_program};
use kiln_sdk::spec::VmSpec;
use kiln_sdk::{Client, CreateVm};
use kiln_test_files::TestDirectory;
use kiln_tls::TestAuthority;
use kiln_tls_gateway::{Gateway, TestRouter};
use serde_json::{Value, json};

/// The interval at which the servers look for requests.
const INTERVAL: Duration = Duration::from_micros(200);

/// A simulated VM with the name `web`, and the credentials of a client.
struct RemoteVm {
    url: String,
    directory: TestDirectory,
    authority: TestAuthority,
    is_over: Arc<AtomicBool>,
    servers: Vec<JoinHandle<()>>,
}

impl RemoteVm {
    fn start() -> Self {
        let directory = TestDirectory::new("remote");
        let authority = TestAuthority::default();
        let host = authority.write_host_credentials(&directory);
        let client = authority.write_client_credentials(&directory);
        fs::rename(client.host_authority, directory.join("authority.pem")).unwrap();

        let socket = directory.join("api");
        let version = Version::new("1.2.3", &[], SnapshotFormats::default());
        let mut server = Server::bind(&socket, version).unwrap();
        let mut service = SimulatedService::default();
        let mut gateway = Gateway::open((Ipv4Addr::LOCALHOST, 0).into(), &host, &socket).unwrap();
        let url = format!("https://{}", gateway.address().unwrap());
        let is_over = Arc::new(AtomicBool::new(false));
        let servers = vec![
            serve(&is_over, move || {
                server.serve(&mut service);
                if service.saving == SavingState::Writing {
                    service.saving = SavingState::Done;
                }
            }),
            serve(&is_over, move || {
                gateway.serve();
            }),
        ];
        let spec = json!({
            "name": "web",
            "boot": { "kernel": "/vmlinux" },
            "disks": [{ "path": "/data", "id": "data" }],
        });
        let request = CreateVm::new(VmSpec::from_value(spec).unwrap()).started();
        Client::new(socket).create(&request).unwrap();
        Self {
            url,
            directory,
            authority,
            is_over,
            servers,
        }
    }

    /// Starts a gateway that serves the VM below the path `/team`, and writes `token` to the
    /// credentials for it. The certificate of the client is no longer available.
    fn start_gateway(&self, valid_token: &str, token: &str) -> TestRouter {
        let vms = vec![("/team".to_owned(), self.directory.join("api"))];
        let gateway = TestRouter::start(&self.authority, valid_token, vms);
        let credentials = self.directory.join(gateway.address().to_string());
        fs::create_dir(&credentials).unwrap();
        let bundle = self.authority.write_bundle(&credentials);
        fs::rename(bundle, credentials.join("authority.pem")).unwrap();
        fs::write(credentials.join("token"), format!("{token}\n")).unwrap();
        let _ = fs::remove_file(self.directory.join("client.pem"));
        gateway
    }

    /// Runs a command. The arguments contain `VM` in place of the URL.
    fn run(&self, arguments: &[&str]) -> Output {
        run_program(&mut self.command(arguments)).unwrap()
    }

    /// Prepares a command like [`Self::run`].
    fn command(&self, arguments: &[&str]) -> Command {
        let arguments = arguments.iter().map(|argument| match *argument {
            "VM" => &self.url,
            other => other,
        });
        let mut command = Command::new(env!("CARGO_BIN_EXE_kiln"));
        command.args(arguments).stdin(Stdio::null());
        command.env("KILN_CREDENTIALS", &*self.directory);
        command.current_dir(&self.directory);
        command
    }

    /// Runs a successful command, and returns its output.
    fn output_of(&self, arguments: &[&str]) -> String {
        let output = self.run(arguments);
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn state(&self) -> String {
        let vm: Value = serde_json::from_str(&self.output_of(&["inspect", "VM"])).unwrap();
        vm["state"].as_str().unwrap().to_owned()
    }
}

/// Repeats `turn` on a new thread until the end of the test.
fn serve(is_over: &Arc<AtomicBool>, mut turn: impl FnMut() + Send + 'static) -> JoinHandle<()> {
    let is_over = Arc::clone(is_over);
    thread::spawn(move || {
        while !is_over.load(Ordering::Relaxed) {
            turn();
            thread::sleep(INTERVAL);
        }
    })
}

impl Drop for RemoteVm {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Relaxed);
        for server in self.servers.drain(..) {
            let () = result_of("the last turn of a server", server);
        }
    }
}

#[test]
fn commands_change_the_state_of_a_remote_vm() {
    let vm = RemoteVm::start();
    assert_eq!(vm.state(), "running");
    vm.output_of(&["pause", "VM"]);
    assert_eq!(vm.state(), "paused");
    vm.output_of(&["resume", "VM"]);
    vm.output_of(&["resize", "VM", "--memory", "2GiB"]);
    assert!(vm.output_of(&["inspect", "VM"]).contains("2GiB"));
    vm.output_of(&["device", "rm", "VM", "data"]);
    vm.output_of(&["metrics", "VM"]);
    vm.output_of(&["stop", "VM"]);
    let events = vm.output_of(&["events", "VM"]);
    let events = events.lines().map(|line| line.split_once("  ").unwrap().1);
    let expected = [
        "created",
        "paused",
        "resumed",
        "the guest has released the disk `data`",
        "stopped (killed)",
    ];
    assert_eq!(events.collect::<Vec<_>>(), expected);
    vm.output_of(&["rm", "VM"]);
}

#[test]
fn the_events_continue_after_a_restart_in_the_same_process() {
    let vm = RemoteVm::start();
    vm.output_of(&["stop", "VM"]);
    vm.output_of(&["start", "VM"]);
    let mut command = vm.command(&["events", "VM"]);
    let mut follower = RunningProgram::start(command.stdout(Stdio::piped())).unwrap();
    let mut events = BufReader::new(LimitedReader::new(follower.stdout.take().unwrap())).lines();
    let mut next = |expected: &str| {
        let found = events.by_ref().map(Result::unwrap);
        assert!(
            found.take(20).any(|line| line.ends_with(expected)),
            "{expected}"
        );
    };
    next("stopped (killed)");
    next("started");
    vm.output_of(&["stop", "VM"]);
    next("stopped (killed)");
    assert!(end_of(&mut follower).unwrap().success());
}

#[test]
fn the_events_end_with_the_host_of_the_vm() {
    let vm = RemoteVm::start();
    let mut command = vm.command(&["events", "VM"]);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut follower = RunningProgram::start(&mut command).unwrap();
    let mut events = BufReader::new(LimitedReader::new(follower.stdout.take().unwrap()));
    let mut first = String::new();
    events.read_line(&mut first).unwrap();
    assert!(first.ends_with("created\n"), "{first}");
    drop(vm);
    let mut message = String::new();
    let errors = LimitedReader::new(follower.stderr.take().unwrap());
    BufReader::new(errors).read_to_string(&mut message).unwrap();
    assert!(message.starts_with("warning: `https://"), "{message}");
    assert!(message.contains("no event of its stop"), "{message}");
    assert!(end_of(&mut follower).unwrap().success());
}

#[test]
fn an_unknown_device_does_not_affect_the_others() {
    let vm = RemoteVm::start();
    let output = vm.run(&["device", "rm", "VM", "first", "data", "last", ""]);
    assert!(!output.status.success());
    let message = String::from_utf8(output.stderr).unwrap();
    assert_eq!(message.matches("error: ").count(), 3, "{message}");
    assert!(message.contains("a name has 1 to 63 letters"), "{message}");
    vm.output_of(&["stop", "VM"]);
    assert!(
        vm.output_of(&["events", "VM"])
            .contains("released the disk `data`")
    );
}

#[test]
fn an_incomplete_snapshot_of_a_remote_vm_is_detected() {
    let vm = RemoteVm::start();
    // The stream of the simulated VM has no last record.
    let output = vm.run(&["snapshot", "create", "VM", "-"]);
    assert_eq!(output.stdout, b"stream of {}");
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains("KILN-E0506"), "{message}");

    let output = vm.run(&["snapshot", "create", "VM", "saved"]);
    assert!(!output.status.success());
    assert!(!vm.directory.join("saved").exists());

    fs::create_dir(vm.directory.join("taken")).unwrap();
    for command in [
        &["snapshot", "create", "./api", "taken"][..],
        &["dump", "VM", "taken"],
    ] {
        let message = String::from_utf8(vm.run(command).stderr).unwrap();
        assert!(message.contains("fix: specify a new path"), "{message}");
    }
    assert!(vm.directory.join("taken").exists());
}

#[test]
fn a_signal_ends_a_migration_to_a_silent_destination() {
    let vm = RemoteVm::start();
    // For the command, the simulated VM is a background VM of this user.
    let vm_directory = vm.directory.join("kiln/web");
    fs::create_dir_all(&vm_directory).unwrap();
    fs::write(vm_directory.join("vm.json"), "{}").unwrap();
    symlink(vm.directory.join("api"), vm_directory.join("api.sock")).unwrap();
    let silent = UnixListener::bind(vm.directory.join("silent")).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_kiln"));
    command.args(["migrate", "web", "./silent"]);
    command.current_dir(&vm.directory).stdin(Stdio::null());
    command.env("XDG_RUNTIME_DIR", &*vm.directory);
    command.env("KILN_IMAGES", vm.directory.join("images"));
    let mut running = command.spawn().unwrap();
    // The destination receives the request, and never answers.
    let (mut connection, _) = silent.accept().unwrap();
    connection.read_exact(&mut [0]).unwrap();
    let mut kill = Command::new("kill");
    kill.args(["-TERM", &running.id().to_string()]);
    assert!(kill.status().unwrap().success());
    assert_eq!(end_of(&mut running).unwrap().signal(), Some(15));
}

#[test]
fn the_console_of_a_remote_vm_is_printed() {
    let vm = RemoteVm::start();
    assert!(vm.output_of(&["console", "VM"]).ends_with("hello "));
}

#[test]
fn commands_reach_a_vm_behind_a_gateway() {
    let vm = RemoteVm::start();
    let gateway = vm.start_gateway("hidden", "hidden");
    let api = format!("https://{}/team", gateway.address());
    for url in [&api, &format!("{api}/v1/vms/web")] {
        assert!(vm.output_of(&["inspect", url]).contains("running"));
        assert!(vm.output_of(&["console", url]).ends_with("hello "));
    }
    let url = format!("{api}/v1/vms/web");
    vm.output_of(&["stop", &url]);
    assert!(vm.output_of(&["events", &url]).contains("stopped"));

    let output = vm.run(&["inspect", &format!("{api}/v1/vms/other")]);
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains("KILN-E0302"), "{message}");
    let requests = gateway.requests();
    assert!(requests.iter().all(|head| head.contains(" /team/v1/")));
}

#[test]
fn a_token_is_only_for_its_host() {
    let vm = RemoteVm::start();
    let refusing = vm.start_gateway("other", "hidden");
    let url = format!("https://{}/team", refusing.address());
    let output = vm.run(&["inspect", &url]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains("KILN-E1005"), "{message}");
    assert!(!message.contains("hidden"), "{message}");

    // The credentials contain a token for the first gateway only.
    let vms = Vec::new();
    let second = TestRouter::start(&vm.authority, "hidden", vms);
    let output = vm.run(&["inspect", &format!("https://{}", second.address())]);
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains("KILN-E1002"), "{message}");
    assert!(
        message.contains(&format!("{}/token", second.address())),
        "{message}"
    );
    assert_eq!(second.requests(), Vec::<String>::new());
}

#[test]
fn commands_accept_the_path_of_a_socket() {
    let vm = RemoteVm::start();
    let socket = "./api";
    assert!(vm.output_of(&["inspect", socket]).contains("running"));
    assert!(vm.output_of(&["console", socket]).ends_with("hello "));
    assert!(vm.output_of(&["metrics", socket]).contains("vm=\"web\""));
    vm.output_of(&["pause", socket]);
    assert_eq!(vm.state(), "paused");
    vm.output_of(&["resume", socket]);
    vm.output_of(&["resize", socket, "--memory", "2GiB"]);
    vm.output_of(&["device", "rm", socket, "data"]);

    for arguments in [
        &["logs", socket][..],
        &["fork", socket],
        &["device", "add", socket, "--disk", "/data"],
        &["disk", "merge", "--vm", socket, "--output", "merged"],
    ] {
        let output = vm.run(arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains("background VM"), "{message}");
    }

    vm.output_of(&["stop", socket]);
    assert!(
        vm.output_of(&["events", socket])
            .ends_with("stopped (killed)\n")
    );
    vm.output_of(&["rm", socket]);
    let message = String::from_utf8(vm.run(&["inspect", socket]).stderr).unwrap();
    assert!(message.contains("KILN-E0302"), "{message}");
    let message = String::from_utf8(vm.run(&["inspect", "./missing"]).stderr).unwrap();
    assert!(message.contains("KILN-E0306"), "{message}");
}
