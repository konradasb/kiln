//! Integration tests of `kiln serve`: the HTTP API with Linux guests.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;
use std::{fs, io};

use kiln_api::Feature;
use kiln_lab_files::{
    RunningProgram, end_of, is_met_within, kiln_program, lab_kernel, lab_root_disk, output_of,
    run_program, wait_until,
};
use kiln_test_files::TestDirectory;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};

/// The time limit for a response, an event or a state of the VM.
const DEADLINE: Duration = Duration::from_secs(60);

/// Returns the spec of a VM that runs a shell script from the root disk of the lab.
fn spec(script: &str) -> Value {
    json!({
        "name": "web",
        "boot": {
            "kernel": lab_kernel(),
            "extra_arguments": format!("init=/bin/sh -- -c \"{script}\""),
        },
        "memory": { "size": "256MiB" },
        "disks": [{
            "path": lab_root_disk(),
            "read_only": true,
        }],
        "serial": { "output": "none" },
    })
}

/// A `kiln serve` process with an API client. It ends before its directory is removed.
struct Served {
    kiln: RunningProgram,
    directory: TestDirectory,
    client: BufReader<UnixStream>,
}

impl Served {
    fn start() -> Self {
        Self::start_with(Command::new(kiln_program()))
    }

    /// Starts the process with a command that needs only the arguments of Kiln.
    fn start_with(mut command: Command) -> Self {
        let directory = TestDirectory::new("serve");
        let socket = directory.join("api");
        command.arg("serve").arg("--socket").arg(&socket);
        let kiln = RunningProgram::start(command.stdin(Stdio::null())).unwrap();
        // The server accepts connections as soon as the socket exists.
        wait_until("the socket", || socket.exists());
        let client = UnixStream::connect(&socket).unwrap();
        client.set_read_timeout(Some(DEADLINE)).unwrap();
        Self {
            kiln,
            directory,
            client: BufReader::new(client),
        }
    }

    /// Sends a request on the persistent connection, and returns the status and the JSON document.
    fn send(&mut self, method: &str, path: &str, body: &str) -> (u16, Value) {
        let length = body.len();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: kiln\r\nContent-Length: {length}\r\n\r\n{body}"
        );
        self.client.get_mut().write_all(request.as_bytes()).unwrap();
        let status = self.read_line();
        let mut length = 0;
        loop {
            let header = self.read_line();
            if header == "\r\n" {
                break;
            }
            if let Some(value) = header.strip_prefix("Content-Length: ") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut document = vec![0; length];
        self.client.read_exact(&mut document).unwrap();
        let status = status.split(' ').nth(1).unwrap().parse().unwrap();
        (
            status,
            serde_json::from_slice(&document).unwrap_or_default(),
        )
    }

    fn read_line(&mut self) -> String {
        let mut line = String::new();
        let count = self.client.read_line(&mut line).unwrap();
        assert_ne!(count, 0, "Kiln has exited: {:?}", self.kiln.try_wait());
        line
    }

    fn create(&mut self, spec: &Value, start: bool) -> (u16, Value) {
        let body = json!({ "spec": spec, "start": start }).to_string();
        self.send("POST", "/v1/vms", &body)
    }

    /// Waits until the VM has this state, and returns the VM.
    fn wait_for_state(&mut self, state: &str) -> Value {
        let mut vm = Value::Null;
        let has_state = is_met_within(DEADLINE, || {
            (_, vm) = self.send("GET", "/v1/vms/web", "");
            vm["state"] == state
        });
        assert!(has_state, "not {state}: {vm}");
        vm
    }

    /// Returns the lines of the event stream of the VM, on a connection of its own.
    fn follow_events(&self) -> impl Iterator<Item = String> + use<> {
        let mut follower = UnixStream::connect(self.directory.join("api")).unwrap();
        follower.set_read_timeout(Some(DEADLINE)).unwrap();
        let request = "GET /v1/vms/web/events HTTP/1.1\r\n\r\n";
        follower.write_all(request.as_bytes()).unwrap();
        BufReader::new(follower).lines().map(Result::unwrap)
    }

    /// Waits until the process has a thread with this name.
    fn wait_for_thread(&self, name: &str) {
        let threads = format!("/proc/{}/task", self.kiln.id());
        let has_name = |thread: io::Result<fs::DirEntry>| {
            let found = fs::read_to_string(thread.unwrap().path().join("comm"));
            found.is_ok_and(|found| found.trim_end() == name)
        };
        wait_until(name, || fs::read_dir(&threads).unwrap().any(has_name));
    }

    /// Waits until the process exits by itself, and checks that it has removed its socket.
    fn wait_for_end(mut self) -> ExitStatus {
        let status = end_of(&mut self.kiln).unwrap();
        assert_eq!(fs::read_dir(&self.directory).unwrap().count(), 0);
        status
    }
}

#[test]
#[ignore = "needs a lab host"]
fn the_api_controls_the_vm_lifecycle() {
    let mut served = Served::start();
    let spec = spec("while true; do busybox sleep 1; done");
    assert_eq!(
        served.send("GET", "/v1/vms", ""),
        (200, json!({ "vms": [] }))
    );
    let (status, vm) = served.create(&spec, false);
    assert_eq!(status, 201, "{vm}");
    assert_eq!(vm["state"], "created");
    assert_eq!(vm["process"]["id"], served.kiln.id());
    // The document contains the default values, and the requested values are unchanged.
    assert_eq!(vm["spec"]["disks"][0]["id"], "disk0");
    assert_eq!(vm["spec"]["boot"], spec["boot"]);
    // A repeated request has no effect, except for changed fields.
    assert_eq!(served.create(&spec, false), (200, vm.clone()));
    assert_eq!(served.create(&spec, true).1["state"], "running");
    let mut other = spec.clone();
    other["cpu"] = json!({ "count": 2 });
    let (status, problem) = served.create(&other, false);
    assert_eq!((status, &problem["code"]), (409, &json!("KILN-E0303")));

    for (action, state) in [
        ("pause", "paused"),
        ("pause", "paused"),
        ("resume", "running"),
        ("pause", "paused"),
    ] {
        let (status, vm) = served.send("POST", &format!("/v1/vms/web/{action}"), "");
        assert_eq!((status, &vm["state"]), (200, &json!(state)), "{vm}");
    }
    let (status, problem) = served.send("POST", "/v1/vms/web/start", "");
    assert_eq!((status, &problem["code"]), (409, &json!("KILN-E0301")));
    let (_, vm) = served.send("POST", "/v1/vms/web/stop", "");
    assert_eq!(vm["state"], "stopped");
    assert_eq!(vm["stop"], json!({ "reason": "killed" }));
    assert_eq!(served.send("DELETE", "/v1/vms/web", "").0, 204);
    assert!(served.wait_for_end().success());
}

/// Returns the request that sets a deadline.
fn deadline(after_ms: u32, action: &str) -> String {
    let deadline = json!({ "after_ms": after_ms, "action": action });
    json!({ "lifecycle": { "deadline": deadline } }).to_string()
}

#[test]
#[ignore = "needs a lab host"]
fn a_deadline_takes_effect_without_a_request() {
    let mut served = Served::start();
    let mut spec = spec("while true; do busybox sleep 1; done");
    spec["lifecycle"] = json!({ "deadline": { "after_ms": 3_600_000, "action": "pause" } });
    let (status, vm) = served.create(&spec, true);
    assert_eq!(status, 201, "{vm}");
    assert!(vm["deadline"]["time_left_ms"].as_u64().unwrap() > 3_000_000);

    // No request arrives before the events.
    let mut events = served.follow_events();
    let (status, vm) = served.send("PATCH", "/v1/vms/web", &deadline(200, "pause"));
    assert_eq!((status, &vm["state"]), (200, &json!("running")), "{vm}");
    for kind in ["deadline-passed", "paused"] {
        let kind = format!(r#""type":"{kind}""#);
        assert!(events.any(|line| line.contains(&kind)), "{kind}");
    }
    let (_, vm) = served.send("GET", "/v1/vms/web", "");
    assert_eq!(vm["state"], "paused");
    assert_eq!(vm["deadline"], json!({ "time_left_ms": 0 }));
    let (status, problem) = served.send("POST", "/v1/vms/web/resume", "");
    assert_eq!((status, &problem["code"]), (409, &json!("KILN-E0316")));
    assert!(problem["fix"].is_string(), "{problem}");

    // A request that fails does not extend the deadline.
    let mut wrong: Value = serde_json::from_str(&deadline(3_600_000, "pause")).unwrap();
    wrong["disks"] = json!({ "none": { "size": "1GiB" } });
    let (status, _) = served.send("PATCH", "/v1/vms/web", &wrong.to_string());
    assert_ne!(status, 200);
    let (_, vm) = served.send("GET", "/v1/vms/web", "");
    assert_eq!(vm["deadline"], json!({ "time_left_ms": 0 }));

    let (status, _) = served.send("PATCH", "/v1/vms/web", &deadline(3_600_000, "stop"));
    assert_eq!(status, 200);
    let (_, vm) = served.send("POST", "/v1/vms/web/resume", "");
    assert_eq!(vm["state"], "running");
    served.send("PATCH", "/v1/vms/web", &deadline(1, "stop"));
    let vm = served.wait_for_state("stopped");
    assert_eq!(vm["stop"], json!({ "reason": "deadline" }));

    // The deadline of a stopped VM can change too.
    let removed = r#"{ "lifecycle": { "deadline": {} } }"#;
    let (status, vm) = served.send("PATCH", "/v1/vms/web", removed);
    assert_eq!((status, &vm["deadline"]), (200, &Value::Null), "{vm}");
    let (_, vm) = served.send("POST", "/v1/vms/web/start", "");
    assert_eq!(vm["state"], "running");
    assert_eq!(served.send("DELETE", "/v1/vms/web", "").0, 204);
    assert!(served.wait_for_end().success());
}

/// The control thread is busy with a request for almost the whole time, so most deadlines pass
/// during one.
#[test]
#[ignore = "needs a lab host"]
fn a_deadline_that_passes_during_a_reclaim_is_reported() {
    let mut served = Served::start();
    let mut spec = spec("while true; do busybox sleep 1; done");
    spec["balloon"] = json!({ "size": "16MiB" });
    let (status, vm) = served.create(&spec, true);
    assert_eq!(status, 201, "{vm}");
    wait_until("the balloon", || {
        let (_, balloon) = served.send("GET", "/v1/vms/web/balloon", "");
        balloon["actual_size"] == balloon["size"]
    });
    let mut events = served.follow_events();
    for _ in 0..20 {
        served.send("PATCH", "/v1/vms/web", &deadline(50, "pause"));
        while served.send("POST", "/v1/vms/web/balloon/reclaim", "").0 == 200 {}
        for kind in ["deadline-passed", "paused"] {
            let kind = format!(r#""type":"{kind}""#);
            assert!(events.any(|line| line.contains(&kind)), "{kind}");
        }
        served.send("PATCH", "/v1/vms/web", &deadline(3_600_000, "pause"));
        let (status, vm) = served.send("POST", "/v1/vms/web/resume", "");
        assert_eq!(status, 200, "{vm}");
    }
}

/// Some of the deadlines pass during the request.
#[test]
#[ignore = "needs a lab host"]
fn a_resume_right_before_the_deadline_is_reported() {
    let mut served = Served::start();
    let spec = spec("while true; do busybox sleep 1; done");
    served.create(&spec, true);
    let mut events = served.follow_events();
    served.send("POST", "/v1/vms/web/pause", "");
    for _ in 0..200 {
        served.send("PATCH", "/v1/vms/web", &deadline(1, "pause"));
        let (status, _) = served.send("POST", "/v1/vms/web/resume", "");
        let mut next = || {
            let kinds = ["resumed", "deadline-passed"];
            let mut kinds_seen = events.by_ref().filter_map(|line| {
                let is_kind = |kind: &&str| line.contains(&format!(r#""type":"{kind}""#));
                kinds.into_iter().find(is_kind)
            });
            kinds_seen.next().unwrap()
        };
        if status == 200 {
            assert_eq!(next(), "resumed");
        }
        assert_eq!(next(), "deadline-passed");
    }
}

/// The kernel kills a process that does not halt its VM within 10 s after the deadline.
#[test]
#[ignore = "needs a lab host"]
fn a_process_that_does_not_react_is_killed_after_the_deadline() {
    let mut served = Served::start();
    let spec = spec("while true; do busybox sleep 1; done");
    served.create(&spec, true);
    let (status, _) = served.send("PATCH", "/v1/vms/web", &deadline(1000, "pause"));
    assert_eq!(status, 200);
    // A stopped thread can no more react than one that waits for storage.
    kill_process(Pid::from_child(&served.kiln), Signal::STOP).unwrap();
    let status = end_of(&mut served.kiln).unwrap();
    assert_eq!(status.signal(), Some(Signal::KILL.as_raw()), "{status}");
}

/// The API guide.
const API_GUIDE: &str = include_str!("../../../docs/api.md");

/// Returns the first `curl` command in a text. The command ends with the quotation mark after its
/// JSON.
fn curl_command(text: &str) -> &str {
    let (_, command) = text.split_at(text.find("curl --unix-socket").unwrap());
    let end = command.match_indices('\'').nth(1).unwrap().0;
    command.get(..=end).unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn the_documented_curl_commands_create_a_vm() {
    let program = kiln_program();
    let help = run_program(
        Command::new(program)
            .args(["serve", "--help"])
            .stdin(Stdio::null()),
    );
    let help = String::from_utf8(help.unwrap().stdout).unwrap();
    for text in [help.as_str(), API_GUIDE] {
        let served = Served::start();
        let command = curl_command(text)
            .replace("vm.sock", "api")
            .replace("/images/vmlinux", lab_kernel().to_str().unwrap())
            .replace("/images/web.ext4", lab_root_disk().to_str().unwrap());
        let mut shell = Command::new("sh");
        shell.args(["-c", &command]).stdin(Stdio::null());
        let output = run_program(shell.current_dir(&served.directory)).unwrap();
        let vm: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        assert_eq!(vm["state"], "running", "{command}: {output:?}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_failed_request_can_be_corrected() {
    let mut served = Served::start();
    let mut wrong = spec("busybox reboot -f");
    wrong["disks"][0]["path"] = json!("/nowhere");
    let (status, problem) = served.create(&wrong, true);
    assert_eq!((status, &problem["code"]), (422, &json!("KILN-E0401")));
    assert_eq!(served.create(&spec("busybox reboot -f"), true).0, 201);
    let vm = served.wait_for_state("stopped");
    assert_eq!(vm["stop"], json!({ "reason": "rebooted" }));
    assert_eq!(served.send("DELETE", "/v1/vms/web", "").0, 204);
    assert!(served.wait_for_end().success());
}

/// A refused request uses up the resources that the idle process has created for the next VM.
#[test]
#[ignore = "needs a lab host"]
fn an_idle_process_prepares_for_a_vm_again_after_a_refused_request() {
    let mut served = Served::start();
    served.wait_for_thread("vcpu0");
    let mut wrong = spec("poweroff -f");
    wrong["disks"][0]["path"] = json!("/nowhere");
    assert_eq!(served.create(&wrong, true).0, 422);
    served.wait_for_thread("vcpu0");
    assert_eq!(served.create(&spec("poweroff -f"), true).0, 201);
    served.wait_for_state("stopped");
}

/// Another thread allocates the guest memory while the server opens the files.
#[test]
#[ignore = "needs a lab host"]
fn a_client_learns_that_the_memory_is_too_large() {
    let mut served = Served::start();
    let mut spec = spec("poweroff -f");
    spec["memory"] = json!({ "size": "256TiB" });
    let (status, problem) = served.create(&spec, false);
    assert_eq!((status, &problem["code"]), (503, &json!("KILN-E0104")));
    spec["memory"] = json!({ "size": "256MiB" });
    let (status, vm) = served.create(&spec, false);
    assert_eq!(status, 201, "{vm}");
}

/// Returns the private memory of a process.
fn private_memory_kib(process: u32) -> u64 {
    let status = fs::read_to_string(format!("/proc/{process}/status")).unwrap();
    let line = status.lines().find(|line| line.starts_with("RssAnon:"));
    let size = line.unwrap().split_whitespace().nth(1);
    size.unwrap().parse().unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn a_stopped_vm_frees_its_memory_and_starts_again() {
    let mut served = Served::start();
    let mut spec = spec(
        "busybox head -c 50000000 /dev/zero | busybox tail -c 50000000 >/dev/null; \
         busybox reboot -f",
    );
    spec["lifecycle"] = json!({ "on_reboot": "stop" });
    served.create(&spec, false);
    for _ in 0..3 {
        assert_eq!(served.send("POST", "/v1/vms/web/start", "").0, 200);
        let vm = served.wait_for_state("stopped");
        assert_eq!(vm["stop"], json!({ "reason": "rebooted" }));
        // The loader thread frees the memory with a short delay.
        wait_until("the memory is free", || {
            private_memory_kib(served.kiln.id()) <= 8 << 10
        });
    }
    assert_eq!(served.send("DELETE", "/v1/vms/web", "").0, 204);
    assert!(served.wait_for_end().success());
}

#[test]
#[ignore = "needs a lab host"]
fn the_event_stream_reports_a_guest_reboot() {
    let mut served = Served::start();
    let mut spec = spec("busybox reboot -f");
    spec["lifecycle"] = json!({ "on_reboot": "restart" });
    assert_eq!(served.create(&spec, true).0, 201);
    let events = served.follow_events();
    let mut reboots = events.filter(|line| line.contains(r#""type":"rebooted""#));
    assert_eq!(reboots.by_ref().take(3).count(), 3);
    let (_, vm) = served.send("POST", "/v1/vms/web/stop", "");
    assert_eq!(vm["stop"], json!({ "reason": "killed" }));
}

// aarch64 has no triple faults.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn the_api_reports_the_reason_of_a_crash() {
    let mut served = Served::start();
    let mut spec = spec("busybox reboot -f");
    spec["boot"]["arguments"] = json!("root=/dev/vda ro reboot=t panic=-1");
    assert_eq!(served.create(&spec, true).0, 201);
    let vm = served.wait_for_state("stopped");
    assert_eq!(vm["stop"]["reason"], "crashed");
    assert_eq!(vm["stop"]["problem"]["code"], "KILN-E0902");
    let status = Command::new("kill")
        .arg(served.kiln.id().to_string())
        .status();
    assert!(status.unwrap().success());
    assert!(served.wait_for_end().success());
}

/// Returns the output of `kiln version` as this user.
fn version_as(user: u32) -> Value {
    let mut command = Command::new(kiln_program());
    command.args(["version", "--output=json"]).uid(user);
    command.stdin(Stdio::null());
    let output = run_program(&mut command).unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn the_api_reports_the_available_features() {
    let version = version_as(0);
    let is_supported = |feature: &&Feature| {
        cfg!(target_arch = "x86_64")
            || !matches!(feature, Feature::NestedVirtualization | Feature::HyperV)
    };
    let features = Feature::ALL.iter().filter(is_supported);
    let features: Vec<_> = features.map(|feature| feature.name()).collect();
    assert_eq!(version["features"], json!(features));
    let mut served = Served::start();
    assert_eq!(served.send("GET", "/v1/version", ""), (200, version));
    // The features do not change after the start of a guest, when Kiln can no longer query the
    // host.
    served.create(&spec("while true; do busybox sleep 1; done"), true);
    assert_eq!(served.send("GET", "/v1/version", ""), (200, version_as(0)));
    // A user without access to KVM.
    assert_eq!(version_as(65534)["features"], json!([]));
}

#[test]
#[ignore = "needs a lab host"]
fn a_process_can_open_as_many_files_as_the_host_permits() {
    let mut shell = Command::new("sh");
    let script = "ulimit -Sn 256 && exec \"$0\" \"$@\"";
    shell.args(["-c", script]).arg(kiln_program());
    let served = Served::start_with(shell);
    let limits = fs::read_to_string(format!("/proc/{}/limits", served.kiln.id())).unwrap();
    let limit = limits
        .lines()
        .find(|line| line.starts_with("Max open files"));
    let numbers: Vec<_> = limit.unwrap().split_whitespace().skip(3).take(2).collect();
    assert_ne!(numbers[1], "256", "the host permits no higher limit");
    assert_eq!(numbers[0], numbers[1]);
}

#[test]
#[ignore = "needs a lab host"]
fn on_stop_exit_ends_the_process() {
    for (script, arguments, code) in [
        ("busybox poweroff -f", "root=/dev/vda ro", 0),
        // The kernel panics if the init process exits.
        ("exit 1", "root=/dev/vda ro reboot=k panic=-1", 10),
    ] {
        let mut served = Served::start();
        let mut spec = spec(script);
        spec["lifecycle"] = json!({ "on_stop": "exit" });
        spec["boot"]["arguments"] = json!(arguments);
        let mut follower = UnixStream::connect(served.directory.join("api")).unwrap();
        follower.set_read_timeout(Some(DEADLINE)).unwrap();
        assert_eq!(served.create(&spec, false).0, 201);
        let request = "GET /v1/vms/web/events HTTP/1.1\r\n\r\n";
        follower.write_all(request.as_bytes()).unwrap();
        assert_eq!(served.send("POST", "/v1/vms/web/start", "").0, 200);
        // A client of the event stream receives the reason before the process exits.
        let mut events = String::new();
        follower.read_to_string(&mut events).unwrap();
        assert!(events.contains(r#""type":"stopped""#), "{events}");
        assert_eq!(served.wait_for_end().code(), Some(code), "{events}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_relay_passes_file_descriptors() {
    let mut served = Served::start();
    let (status, vm) = served.create(&spec("exec busybox sleep 1000"), true);
    assert_eq!(status, 201, "{vm}");
    let relay = |script: &str, body: &str| {
        let mut command = Command::new("sh");
        let kiln = kiln_program();
        command.current_dir(&served.directory).env("KILN", kiln);
        command.arg("-c").arg(script).stdin(Stdio::piped());
        let mut relay = command.stdout(Stdio::piped()).spawn().unwrap();
        let length = body.len();
        let request = format!(
            "POST /v1/vms/web/snapshots HTTP/1.1\r\nHost: kiln\r\nConnection: close\r\n\
             Content-Length: {length}\r\n\r\n{body}"
        );
        // The process can exit before it reads the request.
        let _ = relay.stdin.take().unwrap().write_all(request.as_bytes());
        let output = output_of(relay).unwrap();
        let response = String::from_utf8(output.stdout).unwrap();
        (output.status.code(), response)
    };
    let request = json!({ "memory": { "fd": 0 }, "state": { "fd": 1 } }).to_string();
    let script = "exec $KILN relay --socket api --pass /dev/fd/4 --pass /dev/fd/3 3>state 4>memory";
    let (code, response) = relay(script, &request);
    assert_eq!(code, Some(0));
    assert!(response.starts_with("HTTP/1.1 201 "), "{response}");
    let sizes = ["state", "memory"].map(|name| {
        let path = served.directory.join(name);
        let size = fs::metadata(&path).unwrap().len();
        fs::remove_file(path).unwrap();
        size
    });
    assert_eq!(sizes[1], 256 << 20);
    assert_ne!(sizes[0], 0);

    // No server listens at this path, so the client creates no socket.
    let script = "exec $KILN relay --socket none --pass listen=child 2>&1";
    let (code, response) = relay(script, "{}");
    assert_eq!(code, Some(5), "{response}");
    assert!(response.contains("KILN-E0307"), "{response}");
    assert!(!served.directory.join("child").exists());

    assert_eq!(served.send("DELETE", "/v1/vms/web", "").0, 204);
    assert!(served.wait_for_end().success());
}
