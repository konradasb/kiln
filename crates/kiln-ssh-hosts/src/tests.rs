//! Tests with a stand-in for `ssh`, which runs the command line on this computer.
//!
//! The stand-in for `kiln` on the other host is this test program itself: a script starts it with
//! the arguments in the environment, and the test [`stand_in_for_kiln`] then acts as `kiln`.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{env, fs, process};

use kiln_api::{CreateVm, Server, SimulatedService, SnapshotFormats, Version, VmState};
use kiln_error_codes::ErrorCode;
use kiln_sdk::{Client, Error as ClientError};
use kiln_spec::VmSpec;
use serde_json::json;

use crate::{Attendance, Host, HostError, HostList, RELAY_READY, SshProgram, StandardFiles};

/// The variable with the arguments of the stand-in for `kiln`, separated by spaces.
const ARGUMENTS: &str = "KILN_TEST_ARGUMENTS";

/// The time limit for everything in a test.
const PATIENCE: Duration = Duration::from_secs(10);

/// A host with one simulated VM, `web`.
struct TestHost {
    directory: PathBuf,
    host: Host,
    is_over: Arc<AtomicBool>,
    server: Option<JoinHandle<()>>,
}

impl TestHost {
    fn start() -> Self {
        let this = Self::with_kiln(&format!(
            "{ARGUMENTS}=\"$*\" exec '{}' --exact tests::stand_in_for_kiln --nocapture",
            env::current_exe().unwrap().display()
        ));
        let spec = json!({ "name": "web", "boot": { "kernel": "/vmlinux" } });
        let request = CreateVm::new(VmSpec::from_value(spec).unwrap()).started();
        this.local_client().create(&request).unwrap();
        this
    }

    /// Returns a host on which `kiln` is this shell script.
    fn with_kiln(script: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("kiln-ssh-hosts-{}-{number}", process::id());
        let directory = env::temp_dir().join(name);
        fs::create_dir_all(directory.join("bin")).unwrap();
        let path = directory.display();
        write_program(
            &directory.join("bin/kiln"),
            &format!("cd '{path}'\n{script}"),
        );
        // The start-up files of a shell can print something.
        write_program(
            &directory.join("ssh"),
            &format!(
                "echo \"$*\" >>'{path}/calls'\nfor line; do :; done\n\
                 PATH='{path}/bin':$PATH; export PATH; echo welcome >&2\nexec sh -c \"$line\""
            ),
        );
        let version = Version::new("1.2.3", &[], SnapshotFormats::default());
        let mut server = Server::bind(&directory.join("api"), version).unwrap();
        let is_over = Arc::new(AtomicBool::new(false));
        let is_over_there = Arc::clone(&is_over);
        let server = thread::spawn(move || {
            let mut service = SimulatedService::default();
            while !is_over_there.load(Ordering::Relaxed) {
                server.serve(&mut service);
                thread::sleep(Duration::from_micros(200));
            }
        });
        let ssh = SshProgram::at(directory.join("ssh"));
        let mut list = HostList::read(directory.join("hosts.json"), ssh).unwrap();
        list.add("fra1", "root@10.0.0.2".parse().unwrap()).unwrap();
        Self {
            host: list.host("fra1").unwrap(),
            directory,
            is_over,
            server: Some(server),
        }
    }

    /// Returns a client that does not use the host.
    fn local_client(&self) -> Client {
        Client::new(self.directory.join("api")).with_timeout(PATIENCE)
    }

    /// Returns a client of a VM over the stand-in for `ssh`.
    fn client(&self, vm: &str) -> Client {
        self.host.client(vm).with_timeout(PATIENCE)
    }

    /// Returns the process IDs of the relays that have been started.
    fn relays(&self) -> Vec<String> {
        let relays = fs::read_to_string(self.directory.join("relays")).unwrap();
        relays.lines().map(str::to_owned).collect()
    }

    /// Waits until no process of a connection exists.
    fn wait_for_the_end_of_connections(&self) {
        let deadline = Instant::now() + PATIENCE;
        for id in self.relays() {
            while exists(&id) {
                assert!(Instant::now() < deadline, "a connection remains");
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

impl Drop for TestHost {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Relaxed);
        self.server.take().unwrap().join().unwrap();
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// Returns whether a process exists.
fn exists(id: &str) -> bool {
    let signal = Command::new("kill").args(["-0", id]).output();
    signal.unwrap().status.success()
}

/// Writes an executable shell script.
fn write_program(path: &Path, script: &str) {
    fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Acts as `kiln` on the other host if a test has started this program for that purpose. The
/// current directory is that of the test.
#[test]
fn stand_in_for_kiln() {
    let Ok(arguments) = env::var(ARGUMENTS) else {
        return;
    };
    let arguments: Vec<_> = arguments
        .split(' ')
        .skip_while(|word| *word != "warn")
        .collect();
    let mut output = fs::File::from(io::stdout().as_fd().try_clone_to_owned().unwrap());
    match arguments.get(3..).unwrap() {
        ["relay", "--announce", "--", "web"] => relay(&mut output),
        ["relay", "--announce", "--", vm] => {
            let message = format!("VM `{vm}` does not exist");
            let line = json!({
                "time": "now", "level": "error", "target": "kiln", "message": message,
                "code": "KILN-E0302", "fix": "list the existing VMs with `kiln ps`",
            });
            io::stderr()
                .write_all(format!("{line}\n").as_bytes())
                .unwrap();
            process::exit(4);
        }
        other => panic!("{other:?}"),
    }
    process::exit(0);
}

/// Acts as `kiln relay`, and records its process ID.
fn relay(output: &mut fs::File) {
    let mut relays = fs::OpenOptions::new();
    let relays = relays.append(true).create(true).open("relays");
    relays
        .unwrap()
        .write_all(format!("{}\n", process::id()).as_bytes())
        .unwrap();
    let mut api = UnixStream::connect("api").unwrap();
    writeln!(output, "\n{RELAY_READY}").unwrap();
    let mut sender = api.try_clone().unwrap();
    let input = thread::spawn(move || {
        let mut input = fs::File::from(io::stdin().as_fd().try_clone_to_owned().unwrap());
        let _ = io::copy(&mut input, &mut sender);
        let _ = sender.shutdown(Shutdown::Write);
    });
    let _ = io::copy(&mut api, output);
    drop(input);
}

#[test]
fn a_client_uses_the_api_of_a_vm_on_a_host() {
    let host = TestHost::start();
    let client = host.client("web");
    assert_eq!(client.vm("web").unwrap().state, VmState::Running);
    client.pause("web").unwrap();
    assert_eq!(
        host.local_client().vm("web").unwrap().state,
        VmState::Paused
    );
    let mut hello = [0; 5];
    let mut console = client.console("web").unwrap();
    console.read_exact(&mut hello).unwrap();
    assert_eq!(&hello, b"hello");
    drop(console);
    host.wait_for_the_end_of_connections();

    let calls = fs::read_to_string(host.directory.join("calls")).unwrap();
    for call in calls.lines() {
        assert!(call.contains("-o BatchMode=yes"), "{call}");
        assert!(call.contains(" -- root@10.0.0.2 sh -c "), "{call}");
        assert!(!call.contains("StrictHostKeyChecking"), "{call}");
    }
}

#[test]
fn an_idle_connection_ends_with_its_client() {
    let host = TestHost::start();
    let mut events = host.client("web").events("web", None).unwrap();
    events.next().unwrap().unwrap();
    assert!(exists(&host.relays()[0]));
    drop(events);
    host.wait_for_the_end_of_connections();
}

#[test]
fn the_failure_of_a_host_names_its_commands() {
    let host = TestHost::start();
    let Err(ClientError::Problem(problem)) = host.client("db").vm("db") else {
        panic!("the VM exists");
    };
    assert_eq!(problem.code, ErrorCode::VmNotFound.to_string());
    assert_eq!(problem.detail, "on the host `fra1`: VM `db` does not exist");
    let fix = "list the existing VMs with `kiln --host fra1 ps`";
    assert_eq!(problem.fix.unwrap(), fix);
}

#[test]
fn documents_of_a_host_are_checked() {
    let vm = json!({
        "name": "web",
        "state": "running",
        "process": { "id": 1 },
        "spec": { "boot": { "kernel": "/vmlinux" } },
    });
    let answer = |document: &serde_json::Value| {
        let host = TestHost::with_kiln("cat answer; echo '{\"message\": \"slow\"}' >&2");
        fs::write(host.directory.join("answer"), document.to_string()).unwrap();
        (host.host.vms(), host.host.vm("web"))
    };
    let (vms, _) = answer(&json!({ "vms": [vm.clone()], "new": 1 }));
    let vms = vms.unwrap();
    assert_eq!(vms.vms[0].name, "web");
    assert_eq!(vms.warnings, ["slow"]);
    assert_eq!(answer(&vm).1.unwrap().name, "web");

    let mut hostile = vm;
    hostile["name"] = json!("../web");
    for (vms, vm) in [
        answer(&json!({ "vms": [hostile.clone()] })),
        answer(&hostile),
        answer(&json!("web")),
    ] {
        assert!(
            matches!(vms, Err(HostError::InvalidAnswer { .. })),
            "{vms:?}"
        );
        assert!(matches!(vm, Err(HostError::InvalidAnswer { .. })), "{vm:?}");
    }
}

#[test]
fn an_endless_answer_is_refused() {
    let host = TestHost::with_kiln("exec yes");
    let error = host.host.vms().unwrap_err();
    assert!(error.to_string().contains("exceeds"), "{error}");
    let host = TestHost::with_kiln("yes >&2");
    let error = host.host.vms().unwrap_err();
    assert!(error.to_string().contains("exceeds"), "{error}");
    let error = host.client("web").vms().unwrap_err();
    assert!(error.to_string().contains("exceeds"), "{error}");
}

#[test]
fn a_silent_host_does_not_block_a_command() {
    let host = TestHost::with_kiln("exec sleep 100");
    let limit = Some(Duration::from_millis(200));
    let error = host.host.run(&["ps"], limit).unwrap_err();
    assert!(matches!(error, HostError::TimedOut { .. }), "{error}");
    let client = host.host.client("web");
    let error = client.with_timeout(Duration::from_millis(200)).vms();
    let error = error.unwrap_err().to_string();
    assert!(error.contains("did not answer in time"), "{error}");
}

#[test]
fn each_failure_has_a_reason() {
    let error = |script: &str| {
        let host = TestHost::with_kiln(script);
        let client = host.client("web").vms().unwrap_err();
        let error = host.host.vms().unwrap_err();
        let details = (client.to_string(), error.to_string());
        assert!(details.0.contains(&details.1) || matches!(error, HostError::NotReached { .. }));
        error
    };
    let refused = error("echo 'ssh: Connection refused' >&2; exit 255");
    assert!(matches!(refused, HostError::NotReached { .. }), "{refused}");
    assert!(refused.to_string().contains("Connection refused"));
    let old = error("echo \"error: unrecognized subcommand 'x'\" >&2; exit 2");
    assert!(matches!(old, HostError::TooOld { .. }), "{old}");
    let absent = error("exit 127");
    assert!(matches!(absent, HostError::NoKiln { .. }), "{absent}");
    // The shell of the host either has replaced itself with the program or reports its end.
    let crashed = error("kill -9 $$");
    assert!(
        matches!(
            crashed,
            HostError::NotReached { .. } | HostError::InvalidAnswer { .. }
        ),
        "{crashed}"
    );

    let host = TestHost::with_kiln("");
    let ssh = SshProgram::at(host.directory.join("absent"));
    let mut list = HostList::read(host.directory.join("other.json"), ssh).unwrap();
    list.add("fra1", "fra1".parse().unwrap()).unwrap();
    let error = list.host("fra1").unwrap().vms().unwrap_err();
    assert!(error.to_string().contains("cannot run `ssh`"), "{error}");
}

#[test]
fn arguments_do_not_run_as_shell_code_on_the_host() {
    let host = TestHost::with_kiln("for word; do echo \"[$word]\"; done");
    for hostile in [
        "$(touch hacked)",
        "'; touch hacked; '",
        "a b",
        "-oProxyCommand=id",
    ] {
        let mut command = host
            .host
            .command(StandardFiles::Separate, ["exec", hostile]);
        let output = command.output().unwrap().stdout;
        let expected = format!("[exec]\n[{hostile}]\n");
        assert_eq!(String::from_utf8(output).unwrap(), expected);
    }
    assert!(!host.directory.join("hacked").exists());
}

#[test]
fn only_an_attended_host_asks_questions() {
    let host = TestHost::with_kiln("");
    let options = |attendance, files| {
        let host = host.host.clone().with_attendance(attendance);
        let command = host.command(files, ["ps"]);
        let options = command
            .get_args()
            .map(|word| word.to_str().unwrap().to_owned());
        options.collect::<Vec<_>>()
    };
    let attended = options(Attendance::Attended, StandardFiles::Terminal);
    assert_eq!(attended[0], "-t");
    assert!(!attended.contains(&"BatchMode=yes".to_owned()));
    let unattended = options(Attendance::Unattended, StandardFiles::Separate);
    assert_eq!(unattended[0], "-T");
    assert!(unattended.contains(&"BatchMode=yes".to_owned()));
}
