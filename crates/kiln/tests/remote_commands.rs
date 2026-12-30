//! Tests of the commands on a host without KVM, with a simulated VM behind `kiln expose` or behind
//! a simulated gateway with access tokens.
//!
//! On Linux, `expose.rs` tests the same commands with real guests.
#![cfg(not(target_os = "linux"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use std::{env, fs, process};

use kiln_api::{SavingState, Server, SimulatedService, SnapshotFormats, Version};
use kiln_lab_files::run_program;
use kiln_sdk::spec::VmSpec;
use kiln_sdk::{Client, CreateVm};
use kiln_tls::TestAuthority;
use kiln_tls_gateway::{Gateway, TestRouter};
use serde_json::{Value, json};

/// The interval at which the servers look for requests.
const INTERVAL: Duration = Duration::from_micros(200);

/// A simulated VM with the name `web`, and the credentials of a client.
struct RemoteVm {
    url: String,
    directory: PathBuf,
    authority: TestAuthority,
    is_over: Arc<AtomicBool>,
    servers: Vec<JoinHandle<()>>,
}

impl RemoteVm {
    fn start() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let directory = env::temp_dir().join(format!("kiln-remote-{}-{number}", process::id()));
        fs::create_dir(&directory).unwrap();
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
        let arguments = arguments.iter().map(|argument| match *argument {
            "VM" => &self.url,
            other => other,
        });
        let mut command = Command::new(env!("CARGO_BIN_EXE_kiln"));
        command.args(arguments).stdin(Stdio::null());
        command.env("KILN_CREDENTIALS", &self.directory);
        run_program(command.current_dir(&self.directory)).unwrap()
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
            server.join().unwrap();
        }
        fs::remove_dir_all(&self.directory).unwrap();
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
fn an_unknown_device_does_not_affect_the_others() {
    let vm = RemoteVm::start();
    let output = vm.run(&["device", "rm", "VM", "first", "data", "last"]);
    assert!(!output.status.success());
    let message = String::from_utf8(output.stderr).unwrap();
    assert_eq!(message.matches("error: ").count(), 2, "{message}");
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
fn a_name_is_refused_with_a_reason() {
    let vm = RemoteVm::start();
    for arguments in [&["stop", "web"][..], &["metrics"], &["rm", "--stopped"]] {
        let output = vm.run(arguments);
        assert_eq!(output.status.code(), Some(4), "{output:?}");
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains("VMs run only on Linux"), "{message}");
        assert!(message.contains("https://"), "{message}");
    }
}
