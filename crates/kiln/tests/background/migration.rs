//! `kiln migrate` between two processes, whose threads are confined.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use kiln_lab_files::{
    LimitedReader, RunningProgram, end_of, lab_kernel, result_of, run_program, wait_until,
};
use kiln_sdk::spec::VmSpec;
use kiln_sdk::{Client, CreateVm, MigrationOptions, VmState};
use kiln_tls::TestAuthority;
use rustix::net::sockopt::socket_peercred;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::json;

use crate::images::{IMAGE, import, vms_with_files};
use crate::user::{AGENT, COUNT, User};

/// Starts a process without a VM. Returns its socket too.
fn serve(user: &User, name: &str) -> (RunningProgram, PathBuf) {
    let socket = user.directory.join(name);
    let mut command = user.command(&["serve", "--socket"]);
    let process = RunningProgram::start(command.arg(&socket)).unwrap();
    wait_until("the socket", || socket.exists());
    (process, socket)
}

/// Exposes the process at this socket. Returns the URL too.
fn expose(user: &User, authority: &TestAuthority, socket: &Path) -> (RunningProgram, String) {
    let host = authority.write_host_credentials(&user.directory);
    let mut command = user.command(&["expose", "--listen", "127.0.0.1:0", "--socket"]);
    command.arg(socket);
    command.arg("--certificate").arg(host.certificate);
    command.arg("--key").arg(host.key);
    command.arg("--client-authority").arg(host.client_authority);
    let mut gateway = RunningProgram::start(command.stdout(Stdio::piped())).unwrap();
    let mut address = String::new();
    let output = gateway.stdout.take().unwrap();
    BufReader::new(LimitedReader::new(output))
        .read_line(&mut address)
        .unwrap();
    (gateway, format!("https://{}", address.trim()))
}

/// Starts a VM with the guest agent, and writes a file in its memory.
fn start(user: &User) {
    let socket = user.directory.join("first.vsock");
    let vsock = format!("--vsock={}", socket.display());
    let script = format!("busybox mount -t tmpfs none /tmp; {AGENT}");
    user.run_script(&["run", "--detach", &vsock], "web", &script);
    let write = "echo kept >/tmp/file";
    user.kiln(&["exec", "--wait=60", "web", "--", "sh", "-c", write]);
}

/// Checks that the guest runs at the destination with its memory.
fn check_arrival(user: &User, socket: &Path) {
    user.expect_no_vms();
    let client = Client::new(socket);
    assert_eq!(client.vm("web").unwrap().state, VmState::Running);
    let agent = client.guest_agent("web");
    let copy = user.directory.join("copy");
    agent.copy_out("/tmp/file", &copy).unwrap();
    assert_eq!(fs::read(copy).unwrap(), b"kept\n");
    client.pause("web").unwrap();
    client.resume("web").unwrap();
    client.delete("web").unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_moves_to_another_process() {
    let user = User::new();
    start(&user);
    // The socket of the source still exists, so the destination cannot create its own.
    let (_failed, socket) = serve(&user, "refused");
    let to = socket.to_str().unwrap();
    user.expect_failure(&["migrate", "web", to], 1, "KILN-E0520");
    assert_eq!(user.inspect("web")["state"], "running");
    let failed = r#"kiln_vm_operations_total{vm="web",operation="migration",result="failed"} 1"#;
    assert!(user.kiln(&["metrics"]).lines().any(|line| line == failed));

    let (mut destination, socket) = serve(&user, "second");
    let vsock = format!("--vsock={}", user.directory.join("second.vsock").display());
    let to = socket.to_str().unwrap();
    assert_eq!(user.kiln(&["migrate", &vsock, "web", to]), "web\n");
    check_arrival(&user, &socket);
    assert!(end_of(&mut destination).unwrap().success());
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_moves_through_a_gateway() {
    let user = User::new();
    start(&user);
    let (_destination, socket) = serve(&user, "second");
    let authority = TestAuthority::default();
    let (_gateway, url) = expose(&user, &authority, &socket);
    let client = authority.write_client_credentials(&user.directory);
    fs::rename(client.host_authority, user.directory.join("authority.pem")).unwrap();

    let vsock = format!("--vsock={}", user.directory.join("second.vsock").display());
    let mut migrate = user.command(&["migrate", &vsock, "web", &url]);
    let migrate = migrate.env("KILN_CREDENTIALS", &*user.directory);
    let outcome = run_program(migrate).unwrap();
    assert!(outcome.status.success(), "{outcome:?}");
    // The VM can be reached through the same gateway.
    let mut inspect = user.command(&["inspect", &url]);
    let inspect = run_program(inspect.env("KILN_CREDENTIALS", &*user.directory));
    assert!(inspect.unwrap().status.success());
    check_arrival(&user, &socket);
}

/// Starts a background process that waits for a VM. Returns its socket.
pub(crate) fn wait_for_vm(user: &User, name: &str) -> PathBuf {
    let name_flag = format!("--name={name}");
    let printed = user.kiln(&["serve", "--detach", &name_flag]);
    assert_eq!(printed, format!("{name}\n"));
    user.directory.join("kiln").join(name).join("api.sock")
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_arrives_as_a_background_vm() {
    let user = User::new();
    // The console log and the vsock socket are in the directory of the VM.
    let script = format!("busybox mount -t tmpfs none /tmp; {AGENT}");
    user.run_script(&["run", "--detach", "--vsock=cid=3"], "web", &script);
    let write = "echo kept >/tmp/file";
    user.kiln(&["exec", "--wait=60", "web", "--", "sh", "-c", write]);
    let socket = wait_for_vm(&user, "moved");
    assert_eq!(user.list().len(), 1);
    user.expect_failure(&["inspect", "moved"], 4, "KILN-E0302");

    // The reserved name does not change.
    user.expect_failure(
        &["migrate", "--name=other", "web", "moved"],
        1,
        "KILN-E0520",
    );
    assert_eq!(user.kiln(&["migrate", "web", "moved"]), "moved\n");
    assert_eq!(user.list(), [("moved".to_owned(), "running".to_owned())]);
    let read = "cat /tmp/file; echo printed >/dev/console";
    assert_eq!(
        user.kiln(&["exec", "moved", "--", "sh", "-c", read]),
        "kept\n"
    );
    wait_until("the console log", || {
        user.kiln(&["logs", "moved"]).contains("printed")
    });

    // The recorded spec is complete.
    let stopped = user.try_kiln(&["stop", "--timeout=0", "moved"]);
    assert_eq!(stopped.code, Some(0), "{stopped:?}");
    user.kiln(&["start", "moved"]);
    user.kiln(&["exec", "--wait=60", "moved", "--", "true"]);
    user.kiln(&["rm", "--force", "moved"]);
    user.expect_no_vms();
    assert!(!socket.parent().unwrap().exists());
}

/// Slows a process down until `is_done`.
fn slow_down(process: Pid, is_done: &AtomicBool) {
    while !is_done.load(Ordering::Relaxed) {
        kill_process(process, Signal::STOP).unwrap();
        thread::sleep(Duration::from_millis(2));
        kill_process(process, Signal::CONT).unwrap();
        thread::sleep(Duration::from_micros(100));
    }
}

/// Connects the client of `listener` to the process at `destination`, which is slow from the
/// release of the VM on. Returns whether one of the `records` still existed when the process
/// refused the VM.
fn relay_refusal(listener: &UnixListener, destination: &Path, records: &[PathBuf]) -> Option<bool> {
    let (source, _) = listener.accept().unwrap();
    let destination = UnixStream::connect(destination).unwrap();
    let process = socket_peercred(&destination).unwrap().pid;
    let (mut requests, mut received) = (
        source.try_clone().unwrap(),
        destination.try_clone().unwrap(),
    );
    thread::spawn(move || io::copy(&mut requests, &mut received));
    let mut had_record = None;
    let is_done = AtomicBool::new(false);
    thread::scope(|scope| {
        for reply in BufReader::new(LimitedReader::new(destination)).split(b'\n') {
            let mut reply = reply.unwrap();
            let is_received = reply.starts_with(b"{\"received\"");
            is_done.store(!is_received, Ordering::Relaxed);
            if is_received {
                scope.spawn(|| slow_down(process, &is_done));
            }
            if reply.starts_with(b"{\"failed\"") {
                had_record = Some(records.iter().any(|record| record.exists()));
            }
            reply.push(b'\n');
            (&source).write_all(&reply).unwrap();
        }
    });
    source.shutdown(Shutdown::Both).unwrap();
    had_record
}

/// The guest continues at the source after the refusal. If the process at the destination is killed
/// then, nothing may start a second copy of the guest.
#[test]
#[ignore = "needs a lab host"]
fn a_refused_vm_has_no_record_at_the_destination() {
    // On a busy host, the process at the destination can be fast in spite of the interruptions.
    let attempt = (1..=20).find(|_| is_refused_without_a_record());
    println!("refused in attempt {}", attempt.expect("no refusal"));
}

/// Migrates a VM whose deadline passes before the guest resumes, but after the VM was recorded.
/// Checks that nothing remains at the destination. Returns `false` if the guest resumed in time.
fn is_refused_without_a_record() -> bool {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    let destination = wait_for_vm(&user, "moved");
    let records = ["kiln/moved/vm.json", "images/vms/moved/vm.json"];
    let records = records.map(|record| user.directory.join(record));
    let socket = user.directory.join("relay");
    let listener = UnixListener::bind(&socket).unwrap();
    let relay = thread::spawn(move || relay_refusal(&listener, &destination, &records));
    let deadline = r#"--set=lifecycle.deadline={"after_ms":1,"action":"pause"}"#;
    let to = socket.to_str().unwrap();
    let outcome = user.try_kiln(&["migrate", deadline, "web", to]);
    if outcome.code == Some(0) {
        assert_eq!(result_of("the migration", relay), None);
        user.kiln(&["rm", "--force", "moved"]);
        return false;
    }
    assert_eq!(outcome.code, Some(1), "{outcome:?}");
    assert!(outcome.error.contains("KILN-E0316"), "{outcome:?}");
    assert_eq!(result_of("the refusal", relay), Some(false));
    assert_eq!(user.inspect("web")["state"], "running");
    let reserved = user.directory.join("kiln/moved");
    wait_until("the end of the destination", || !reserved.exists());
    assert_eq!(user.list(), [("web".to_owned(), "running".to_owned())]);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
    true
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_that_has_arrived_survives_a_restart_of_the_host() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    wait_for_vm(&user, "moved");
    assert_eq!(user.kiln(&["migrate", "web", "moved"]), "moved\n");
    user.restart_host();
    // The source has no VM any more.
    assert_eq!(user.list(), [("moved".to_owned(), "stopped".to_owned())]);
    user.kiln(&["start", "moved"]);
    user.wait_for_output("moved", "COUNT 3\r\n");
    user.kiln(&["rm", "--force", "moved"]);
    assert_eq!(vms_with_files(&user), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_moves_with_a_copy_of_its_overlay() {
    let user = User::new();
    import(&user, &json!({ "Cmd": ["busybox", "sleep", "100000"] }));
    user.kiln(&["run", "--detach", "--name=web", IMAGE]);
    let write = "echo kept >/file; busybox sync";
    user.kiln(&["exec", "--wait=60", "web", "--", "sh", "-c", write]);
    let overlay = user.directory.join("moved.overlay");
    let disk = format!("--disk=root=overlay={}", overlay.display());
    let migrate =
        |to: &str| ["migrate", "--copy-overlay=root", &disk, "web", to].map(str::to_owned);

    // An existing file is not replaced.
    let (_occupied, socket) = serve(&user, "occupied");
    fs::write(&overlay, "other data").unwrap();
    let arguments = migrate(socket.to_str().unwrap());
    user.expect_failure(&arguments.each_ref().map(String::as_str), 1, "KILN-E0520");
    assert_eq!(fs::read(&overlay).unwrap(), b"other data");
    fs::remove_file(&overlay).unwrap();
    // The socket of the source still exists, which this process finds out after the copy.
    user.expect_failure(&arguments.each_ref().map(String::as_str), 1, "KILN-E0520");
    assert!(!overlay.exists());
    let read = ["--", "busybox", "cat", "/file"];
    assert_eq!(user.kiln(&[&["exec", "web"][..], &read].concat()), "kept\n");

    wait_for_vm(&user, "moved");
    let arguments = migrate("moved");
    // The source would delete the only initramfs.
    let initramfs = user.directory.join("images/vms/web/initramfs.cpio");
    let hidden = user.directory.join("hidden.cpio");
    fs::rename(&initramfs, &hidden).unwrap();
    let refused = arguments.each_ref().map(String::as_str);
    user.expect_failure(&refused, 1, "cannot open its initramfs");
    assert!(!overlay.exists());
    fs::rename(&hidden, &initramfs).unwrap();
    let printed = user.kiln(&arguments.each_ref().map(String::as_str));
    assert_eq!(printed, "moved\n");
    assert_eq!(
        user.kiln(&[&["exec", "moved"][..], &read].concat()),
        "kept\n"
    );
    let disks = user.inspect("moved")["spec"]["disks"].clone();
    assert_eq!(disks[0]["overlay"], json!(overlay));

    // The copy contains the data without the process of the source.
    let stopped = user.try_kiln(&["stop", "--timeout=0", "moved"]);
    assert_eq!(stopped.code, Some(0), "{stopped:?}");
    user.kiln(&["start", "moved"]);
    let read_again = [&["exec", "--wait=60", "moved"][..], &read].concat();
    assert_eq!(user.kiln(&read_again), "kept\n");
    user.kiln(&["rm", "--force", "moved"]);
    user.expect_no_vms();
    assert_eq!(vms_with_files(&user), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_that_has_migrated_does_not_start_again() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    let source = Client::new(user.directory.join("kiln").join("web").join("api.sock"));
    let (mut destination, socket) = serve(&user, "second");
    // Another program than `kiln migrate` may leave the stopped VM.
    let options = MigrationOptions::default();
    let destination_client = Client::new(socket);
    source
        .migrate("web", &destination_client, &options)
        .unwrap();
    user.expect_failure(&["start", "web"], 5, "KILN-E0301");
    user.kiln(&["rm", "web"]);
    destination_client.delete("web").unwrap();
    assert!(end_of(&mut destination).unwrap().success());
}

#[test]
#[ignore = "needs a lab host"]
fn a_change_that_the_destination_would_miss_is_refused() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.kiln(&["pause", "web"]);
    let source = Client::new(user.directory.join("kiln").join("web").join("api.sock"));
    let destination = user.directory.join("silent");
    let listener = UnixListener::bind(&destination).unwrap();
    listener.set_nonblocking(true).unwrap();
    let deadline = r#"--set=lifecycle.deadline={"after_ms":3600000,"action":"pause"}"#;
    let change = ["update", "web", deadline];
    let options = MigrationOptions::default();
    let migration =
        thread::spawn(move || source.migrate("web", &Client::new(destination), &options));
    let mut accepted = None;
    wait_until("the connection of the source", || {
        accepted = listener.accept().ok();
        accepted.is_some()
    });
    let (mut connection, _) = accepted.unwrap();
    let mut reader = LimitedReader::new(connection.try_clone().unwrap());
    let mut request = Vec::new();
    while !request.ends_with(b"}") {
        let mut piece = [0; 1000];
        let length = reader.read(&mut piece).unwrap();
        assert_ne!(length, 0, "incomplete request");
        request.extend(&piece[..length]);
    }
    let response = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n\
                    Upgrade: kiln-migration\r\n\r\n";
    connection.write_all(response.as_bytes()).unwrap();
    // The guest is paused already, so its state is final when the source sends a message.
    reader.read_exact(&mut [0]).unwrap();
    user.expect_failure(&change, 1, "KILN-E0502");
    drop((connection, reader));
    result_of("the end of the migration", migration).unwrap_err();
    // The guest stays here, and so does the change.
    user.kiln(&change);
    let spec = user.inspect("web")["spec"].clone();
    assert_eq!(spec["lifecycle"]["deadline"]["after_ms"], json!(3_600_000));
    user.kiln(&["rm", "--force", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn an_unsuitable_destination_is_named() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", "busybox sleep 1000");
    user.expect_failure(&["migrate", "web", "missing"], 4, "KILN-E0302");
    user.expect_failure(&["migrate", "web", "web"], 5, "KILN-E0303");
    let absent = user.try_kiln(&["migrate", "web", "./absent.sock"]);
    assert!(absent.error.contains("./absent.sock"), "{absent:?}");
    assert_eq!(user.inspect("web")["state"], "running");
}

#[test]
#[ignore = "needs a lab host"]
fn a_client_creates_a_background_vm() {
    let user = User::new();
    let socket = wait_for_vm(&user, "web");
    user.expect_failure(&["serve", "--detach", "--name=web"], 5, "KILN-E0305");
    for command in ["logs", "pause", "fork", "events"] {
        user.expect_failure(&[command, "web"], 4, "still waiting for its VM");
    }
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    spec.name = Some("other".to_owned());
    let client = Client::new(&socket);
    let refused = client.create(&CreateVm::new(spec.clone())).unwrap_err();
    assert!(refused.to_string().contains("with the name `web`"));
    spec.name = None;
    client.create(&CreateVm::new(spec)).unwrap();
    assert_eq!(user.list(), [("web".to_owned(), "created".to_owned())]);
    user.kiln(&["rm", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_waiting_process_is_removed() {
    let user = User::new();
    let socket = wait_for_vm(&user, "web");
    let table = user.kiln(&["ps"]);
    assert!(table.contains("waiting"), "{table}");
    user.kiln(&["rm", "web"]);
    assert!(!socket.parent().unwrap().exists());
    assert_eq!(user.kiln(&["ps"]).lines().count(), 1);
}
