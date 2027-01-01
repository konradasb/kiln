//! Integration tests of `kiln expose`: the API over TCP with TLS client certificates and Linux
//! guests.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::{fs, thread};

use kiln_lab_files::{
    LimitedReader, RunningProgram, end_of, kiln_program, lab_kernel, lab_root_disk, result_of,
    run_program, wait_until,
};
use kiln_sdk::{ByteSize, Client, ClientCredentials, SnapshotOptions, VmState};
use kiln_test_files::TestDirectory;
use kiln_tls::{TestAuthority, TestIdentity};
use serde_json::{Value, json};

/// The time limit for a response.
const DEADLINE: Duration = Duration::from_secs(60);

fn kiln() -> Command {
    let mut command = Command::new(kiln_program());
    command.stdin(Stdio::null());
    command
}

/// A `kiln serve` process with a `kiln expose` gateway.
struct Exposed {
    served: RunningProgram,
    gateway: RunningProgram,
    address: SocketAddr,
    authority: TestAuthority,
    identity: TestIdentity,
    directory: TestDirectory,
}

impl Exposed {
    fn start() -> Self {
        let directory = TestDirectory::new("expose");
        let socket = directory.join("api");
        let mut serve = kiln();
        serve.arg("serve").arg("--socket").arg(&socket);
        let served = RunningProgram::start(&mut serve).unwrap();
        wait_until("the socket", || socket.exists());
        let authority = TestAuthority::default();
        let (gateway, address) = expose(&authority, &directory, &socket);
        Self {
            served,
            gateway,
            address,
            identity: authority.sign(),
            authority,
            directory,
        }
    }

    /// Sends a request on a new connection, and returns all data until the server closes the
    /// connection.
    fn send(&self, method: &str, path: &str, body: &str) -> String {
        let mut answer = String::new();
        let mut client = self.request(method, path, body);
        client.read_to_string(&mut answer).unwrap();
        answer
    }

    /// Sends a request, and returns the connection.
    fn request(&self, method: &str, path: &str, body: &str) -> impl Read + use<> {
        let mut client = self.authority.connect(self.address, Some(&self.identity));
        client.sock.set_read_timeout(Some(DEADLINE)).unwrap();
        let length = body.len();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n{body}"
        );
        client.write_all(request.as_bytes()).unwrap();
        client
    }

    /// Returns the spec of a VM with the name `web` that runs this script.
    fn spec(script: &str) -> Value {
        json!({
            "name": "web",
            "boot": {
                "kernel": lab_kernel(),
                "extra_arguments": format!("init=/bin/sh -- -c \"{script}\""),
            },
            "disks": [{
                "path": lab_root_disk(),
                "read_only": true,
            }],
            "memory": { "size": "128MiB" },
            "serial": { "output": "none" },
        })
    }

    /// Creates a VM with the name `web` that runs this script.
    fn create(&self, script: &str) {
        let body = json!({ "spec": Self::spec(script), "start": true }).to_string();
        let created = self.send("POST", "/v1/vms", &body);
        assert!(created.starts_with("HTTP/1.1 201 "), "{created}");
    }

    /// Waits until the VM has this state.
    fn wait_for_state(&self, state: &str) {
        let state = format!(r#""state":"{state}""#);
        wait_until(&state, || {
            self.send("GET", "/v1/vms/web", "").contains(&state)
        });
    }
}

/// Starts a gateway, and returns its listening address.
fn expose(
    authority: &TestAuthority,
    directory: &Path,
    socket: &Path,
) -> (RunningProgram, SocketAddr) {
    let credentials = authority.write_host_credentials(directory);
    let mut command = kiln();
    command.args(["expose", "--listen", "127.0.0.1:0", "--socket"]);
    command.arg(socket);
    command.arg("--certificate").arg(credentials.certificate);
    command.arg("--key").arg(credentials.key);
    command
        .arg("--client-authority")
        .arg(credentials.client_authority);
    let mut gateway = RunningProgram::start(command.stdout(Stdio::piped())).unwrap();
    let mut address = String::new();
    let output = gateway.stdout.take().unwrap();
    BufReader::new(LimitedReader::new(output))
        .read_line(&mut address)
        .unwrap();
    let address = address.trim().parse().unwrap();
    (gateway, address)
}

#[test]
#[ignore = "needs a lab host"]
fn a_client_with_a_certificate_can_use_the_complete_api() {
    let mut exposed = Exposed::start();
    let version = exposed.send("GET", "/v1/version", "");
    assert!(version.starts_with("HTTP/1.1 200 "), "{version}");
    exposed.create("busybox poweroff -f");

    // The event stream ends when the VM is deleted.
    let mut stream = exposed.request("GET", "/v1/vms/web/events", "");
    let follower = thread::spawn(move || {
        let mut events = String::new();
        stream.read_to_string(&mut events).unwrap();
        events
    });
    exposed.wait_for_state("stopped");
    let deleted = exposed.send("DELETE", "/v1/vms/web", "");
    assert!(deleted.starts_with("HTTP/1.1 204 "), "{deleted}");
    let events = result_of("the end of the event stream", follower);
    assert!(events.contains(r#""type":"stopped""#), "{events}");
    // The gateway exits, because the API socket no longer exists.
    assert!(end_of(&mut exposed.served).unwrap().success());
    assert!(end_of(&mut exposed.gateway).unwrap().success());
}

#[test]
#[ignore = "needs a lab host"]
fn a_remote_client_receives_a_snapshot() {
    const PATH: &str = "/v1/vms/web/snapshots";
    let exposed = Exposed::start();
    exposed.create("while true; do busybox usleep 20000; done");
    let request = json!({ "stream": {} }).to_string();

    // The VM continues to run if a client disconnects during the transfer.
    let mut client = exposed.request("POST", PATH, &request);
    client.read_exact(&mut [0; 1 << 10]).unwrap();
    exposed.wait_for_state("paused");
    drop(client);
    exposed.wait_for_state("running");

    let mut answer = Vec::new();
    let mut client = exposed.request("POST", PATH, &request);
    client.read_to_end(&mut answer).unwrap();
    let end = answer.windows(4).position(|bytes| bytes == b"\r\n\r\n");
    let (head, stream) = answer.split_at(end.unwrap() + 4);
    let head = str::from_utf8(head).unwrap();
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    exposed.wait_for_state("running");

    // The stream contains a complete snapshot of this VM.
    let [file, received] = ["stream", "received"].map(|name| exposed.directory.join(name));
    fs::write(&file, stream).unwrap();
    let mut receive = kiln();
    receive.args(["snapshot", "receive"]).arg(&received);
    receive.stdin(fs::File::open(&file).unwrap());
    let outcome = run_program(&mut receive).unwrap();
    assert!(outcome.status.success(), "{outcome:?}");
    let inspected = run_program(kiln().args(["snapshot", "inspect"]).arg(&received));
    let inspected = String::from_utf8(inspected.unwrap().stdout).unwrap();
    let id = String::from_utf8(outcome.stdout).unwrap();
    assert!(inspected.contains(id.trim()), "{inspected}");

    // An invalid request still receives a problem document.
    let request = json!({ "stream": { "disks": ["other"] } }).to_string();
    let refused = exposed.send("POST", PATH, &request);
    assert!(refused.starts_with("HTTP/1.1 4"), "{refused}");
}

#[test]
#[ignore = "needs a lab host"]
fn the_sdk_controls_a_remote_vm() {
    let mut exposed = Exposed::start();
    let credentials = exposed
        .authority
        .write_client_credentials(&exposed.directory);
    let client = Client::remote(exposed.address.to_string(), &credentials).unwrap();
    let client = client.with_timeout(DEADLINE);
    let script = "while read line; do echo got $line; done";
    let mut spec = Exposed::spec(script);
    spec["serial"] = json!({ "output": "terminal" });
    let request = json!({ "spec": spec, "start": true }).to_string();
    let vm = client.create(&serde_json::from_str(&request).unwrap());
    assert_eq!(vm.unwrap().state, VmState::Running);

    let mut console = BufReader::new(client.console("web").unwrap());
    console.get_ref().set_read_timeout(Some(DEADLINE)).unwrap();
    // The guest discards input that arrives before its shell reads it, so the line is repeated.
    let mut writer = console.get_ref().try_clone().unwrap();
    let is_answered = Arc::new(AtomicBool::new(false));
    let is_done = Arc::clone(&is_answered);
    let typist = thread::spawn(move || {
        while !is_done.load(Ordering::Relaxed) {
            writer.write_all(b"hello\n").unwrap();
            thread::sleep(Duration::from_millis(50));
        }
    });
    let mut line = String::new();
    while !line.contains("got hello") {
        line.clear();
        assert_ne!(console.read_line(&mut line).unwrap(), 0);
    }
    is_answered.store(true, Ordering::Relaxed);
    let () = result_of("the end of the input", typist);

    // The directory and the stream contain complete snapshots, and the VM still runs.
    let options = SnapshotOptions::default();
    let [stored, stream, received] =
        ["stored", "stream", "received"].map(|name| exposed.directory.join(name));
    let snapshot = client.create_snapshot("web", &stored, &options).unwrap();
    assert_eq!(snapshot.memory_size, ByteSize::from_mib(128));
    let inspected = run_program(kiln().args(["snapshot", "inspect"]).arg(&stored));
    let inspected = String::from_utf8(inspected.unwrap().stdout).unwrap();
    assert!(inspected.contains(&snapshot.id), "{inspected}");
    let output = fs::File::create(&stream).unwrap();
    let snapshot = client.stream_snapshot("web", &output, &options).unwrap();
    let mut receive = kiln();
    receive.args(["snapshot", "receive"]).arg(&received);
    let received = run_program(receive.stdin(fs::File::open(&stream).unwrap()));
    assert_eq!(
        String::from_utf8(received.unwrap().stdout).unwrap().trim(),
        snapshot.id
    );
    assert_eq!(client.vm("web").unwrap().state, VmState::Running);

    client.delete("web").unwrap();
    let mut rest = Vec::new();
    console.read_to_end(&mut rest).unwrap();
    assert!(end_of(&mut exposed.served).unwrap().success());
    assert!(end_of(&mut exposed.gateway).unwrap().success());
}

/// A user of the command line on another host.
struct RemoteUser {
    url: String,
    credentials: PathBuf,
}

impl RemoteUser {
    /// Returns a user with a credentials directory that contains the default file names.
    fn of(exposed: &Exposed) -> Self {
        let credentials = exposed.directory.join("credentials");
        fs::create_dir(&credentials).unwrap();
        let written = exposed.authority.write_client_credentials(&credentials);
        fs::rename(written.host_authority, credentials.join("authority.pem")).unwrap();
        Self {
            url: format!("https://{}", exposed.address),
            credentials,
        }
    }

    /// Runs a command. `URL` is replaced with the URL of the VM.
    fn run(&self, words: &[&str]) -> Output {
        let words = words.iter().map(|word| word.replace("URL", &self.url));
        let mut command = kiln();
        command
            .args(words)
            .env("KILN_CREDENTIALS", &self.credentials);
        run_program(&mut command).unwrap()
    }

    /// Runs a command that succeeds, and returns its output.
    fn output(&self, words: &[&str]) -> String {
        let outcome = self.run(words);
        assert!(outcome.status.success(), "{words:?}: {outcome:?}");
        String::from_utf8(outcome.stdout).unwrap()
    }

    /// Runs a command that fails, and returns its exit code and its message.
    fn failure(&self, words: &[&str]) -> (i32, String) {
        let outcome = self.run(words);
        let message = String::from_utf8(outcome.stderr).unwrap();
        (outcome.status.code().unwrap(), message)
    }
}

#[test]
#[ignore = "needs a lab host"]
fn commands_accept_the_url_of_a_remote_vm() {
    let mut exposed = Exposed::start();
    let user = RemoteUser::of(&exposed);
    let (code, message) = user.failure(&["pause", "URL"]);
    assert!(code == 4 && message.contains("KILN-E0302"), "{message}");
    exposed.create("while true; do busybox usleep 20000; done");

    user.output(&["pause", "URL"]);
    let inspected: Value = serde_json::from_str(&user.output(&["inspect", "URL"])).unwrap();
    assert_eq!(
        (&inspected["name"], &inspected["state"]),
        (&json!("web"), &json!("paused"))
    );
    user.output(&["resume", "URL"]);
    exposed.wait_for_state("running");
    let metrics = user.output(&["metrics", "URL"]);
    assert!(
        metrics.contains("kiln_vm_memory_bytes{vm=\"web\"}"),
        "{metrics}"
    );

    let stored = exposed.directory.join("stored");
    let id = user.output(&["snapshot", "create", "URL", stored.to_str().unwrap()]);
    let inspected = user.output(&["snapshot", "inspect", stored.to_str().unwrap()]);
    assert!(inspected.contains(id.trim()), "{inspected}");
    let stream = user.run(&["snapshot", "create", "URL", "-"]);
    assert!(stream.status.success(), "{:?}", stream.stderr);
    assert!(stream.stdout.starts_with(b"{\"kiln_snapshot_stream\""));

    let dump = exposed.directory.join("dump");
    user.output(&["dump", "URL", dump.to_str().unwrap()]);
    assert!(fs::read(&dump).unwrap().starts_with(b"\x7fELF"));
    let stream = user.run(&["dump", "URL", "-"]);
    assert!(stream.status.success(), "{:?}", stream.stderr);
    assert!(stream.stdout.starts_with(b"\x7fELF"));

    // These commands require files or sockets on the host of the VM.
    let of_host: [&[&str]; 3] = [
        &["logs", "URL"],
        &["fork", "URL"],
        &["snapshot", "record", "URL", "stored"],
    ];
    for words in of_host {
        let (code, message) = user.failure(words);
        assert!(code != 0 && message.contains("KILN-E1004"), "{message}");
    }

    // This guest ignores the power button.
    let (code, message) = user.failure(&["rm", "URL"]);
    assert!(code == 5 && message.contains("KILN-E0301"), "{message}");
    user.output(&["stop", "--timeout", "0", "URL"]);
    let events = user.output(&["events", "--output", "json", "URL"]);
    assert!(events.contains(r#""reason":"killed""#), "{events}");
    user.output(&["rm", "URL"]);
    assert!(end_of(&mut exposed.served).unwrap().success());
    assert!(end_of(&mut exposed.gateway).unwrap().success());
    let (code, message) = user.failure(&["inspect", "URL"]);
    assert!(code == 1 && message.contains("KILN-E1003"), "{message}");
}

/// A guest script that runs the agent, and a server that returns the size of its input.
const AGENT: &str = "busybox mount -t devtmpfs none /dev; busybox mount -t proc none /proc; \
    busybox mount -t tmpfs none /tmp; busybox ip link set lo up; \
    busybox nc -lk -s 127.0.0.1 -p 7001 -e busybox wc -c & exec kiln-agent";

#[test]
#[ignore = "needs a lab host"]
fn the_agent_of_a_remote_guest_is_reachable() {
    let exposed = Exposed::start();
    let user = RemoteUser::of(&exposed);
    let mut spec = Exposed::spec(AGENT);
    spec["vsock"] = json!({ "cid": 3, "socket": exposed.directory.join("vsock") });
    let body = json!({ "spec": spec, "start": true }).to_string();
    let created = exposed.send("POST", "/v1/vms", &body);
    assert!(created.starts_with("HTTP/1.1 201 "), "{created}");

    // The first command waits until the guest has booted.
    let release = user.output(&["exec", "--wait=60", "URL", "--", "uname", "-s"]);
    assert_eq!(release, "Linux\n");
    let outcome = user.run(&["exec", "URL", "--", "sh", "-c", "echo wrong >&2; exit 7"]);
    assert_eq!(outcome.status.code(), Some(7));
    assert_eq!(outcome.stderr, b"wrong\n");

    // More than the buffers of all sockets hold.
    let content: Vec<u8> = (0..=250).cycle().take(8 << 20).collect();
    let [original, copy] = ["original", "copy"].map(|name| exposed.directory.join(name));
    fs::write(&original, &content).unwrap();
    user.output(&["cp", original.to_str().unwrap(), "URL:/tmp"]);
    user.output(&["cp", "URL:/tmp/original", copy.to_str().unwrap()]);
    assert!(fs::read(&copy).unwrap() == content);

    let credentials = exposed.directory.join("credentials");
    let client = Client::remote(
        exposed.address.to_string(),
        &ClientCredentials {
            certificate: credentials.join("client.pem"),
            key: credentials.join("client.key"),
            host_authority: credentials.join("authority.pem"),
        },
    );
    let client = client.unwrap();
    let mut server = client.guest_agent("web").connect(7001).unwrap();
    server.write_all(&content).unwrap();
    server.shutdown(Shutdown::Write).unwrap();
    let mut size = String::new();
    server.read_to_string(&mut size).unwrap();
    assert_eq!(size, format!("{}\n", content.len()));

    let error = client.connect_to_guest("web", 9, Duration::from_secs(2));
    let error = error.unwrap_err().to_string();
    assert!(error.contains("no program listens on the port"), "{error}");
    let (code, message) = user.failure(&["exec", "--wait=1", "URL", "--", "missing"]);
    assert!(code == 125 && message.contains("KILN-E0905"), "{message}");
    user.output(&["rm", "--force", "URL"]);
    let (code, message) = user.failure(&["exec", "URL", "--", "ls"]);
    assert!(code == 125 && message.contains("KILN-E1003"), "{message}");
}

#[test]
#[ignore = "needs a lab host"]
fn many_idle_clients_do_not_block_a_request() {
    let exposed = Exposed::start();
    // More than the gateway and the API server have places for.
    let idle = (0..400).map(|_| {
        let authority = &exposed.authority;
        let mut client = authority.connect(exposed.address, Some(&exposed.identity));
        client.sock.set_read_timeout(Some(DEADLINE)).unwrap();
        // The handshake is complete after the first write.
        client.write_all(b"GET ").unwrap();
        client
    });
    let _idle: Vec<_> = idle.collect();
    let version = exposed.send("GET", "/v1/version", "");
    assert!(version.starts_with("HTTP/1.1 200 "), "{version}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_client_without_a_certificate_is_refused() {
    let mut exposed = Exposed::start();
    let mut stranger = exposed.authority.connect(exposed.address, None);
    stranger.sock.set_read_timeout(Some(DEADLINE)).unwrap();
    let _ = stranger.write_all(b"GET /v1/version HTTP/1.1\r\n\r\n");
    assert!(stranger.read(&mut [0]).is_err());
    // The gateway continues to run, and exits only after a signal.
    let version = exposed.send("GET", "/v1/version", "");
    assert!(version.starts_with("HTTP/1.1 200 "), "{version}");
    let gateway = exposed.gateway.id().to_string();
    assert!(
        Command::new("kill")
            .arg(gateway)
            .status()
            .unwrap()
            .success()
    );
    assert!(end_of(&mut exposed.gateway).unwrap().success());
    assert!(exposed.served.try_wait().unwrap().is_none());
}
