//! Tests of commands that a signal interrupts while they write a snapshot or remove VMs.
//!
//! The tests send SIGTERM. SIGINT, which Ctrl-C sends, takes the same path, but these tests may run
//! as a background job of a shell script, and such a job ignores it.

use std::fs::{self, File};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;

use kiln_lab_files::{RunningProgram, end_of, result_of, run_program, wait_until};
use serde_json::json;

use crate::snapshots::wait_until_it_counts;
use crate::user::{COUNT, Storage, User};

/// The number of SIGTERM.
pub(crate) const SIGTERM: i32 = 15;

/// The maximum number of snapshots that may finish before their interruption.
const MAX_ATTEMPTS: u32 = 10;

/// Sends a signal, such as `-TERM`, to a command.
pub(crate) fn send(signal: &str, command: &Child) {
    let mut kill = Command::new("kill");
    kill.args([signal, &command.id().to_string()]);
    assert!(kill.status().unwrap().success());
}

/// Writes a part of a stream, which blocks until the program under test has read most of it.
/// Returns the open pipe, so that the program waits for the rest.
fn write_part<W: Write + Send + 'static>(mut input: W, part: Vec<u8>) -> W {
    let writer = thread::spawn(move || input.write_all(&part).map(|()| input));
    result_of("the write of the stream", writer).unwrap()
}

/// Returns a `kiln` command that ignores a signal, like a command under `nohup` ignores SIGHUP.
fn ignoring(user: &User, signal: &str, arguments: &[&str]) -> Command {
    let command = user.command(arguments);
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", &format!("trap '' {signal}; exec \"$0\" \"$@\"")]);
    shell.arg(command.get_program()).args(command.get_args());
    user.select_directories(&mut shell);
    shell
}

/// Starts a VM whose memory takes some time to copy, and which supports incremental snapshots.
fn start_large_vm(user: &User) {
    let fill = "busybox mount -t tmpfs -o size=80M t /tmp && \
        busybox dd if=/dev/urandom of=/tmp/file bs=1M count=70 2>/dev/null";
    let run = ["run", "--detach", "--set=memory.track_changes=true"];
    user.run_script(&run, "web", &format!("{fill} && {COUNT}"));
    user.wait_for_output("web", "COUNT 3\r\n");
}

/// Runs a command that writes a snapshot, and interrupts it when the file with the memory exists.
/// Returns whether the interruption has removed the snapshot. The command may also finish before
/// the signal arrives, and then the snapshot must be complete.
fn leaves_nothing(user: &User, arguments: &[&str], snapshot: &str) -> bool {
    let mut command = user.command(arguments);
    let mut running = command.stdout(Stdio::null()).spawn().unwrap();
    wait_until("the snapshot has begun", || {
        fs::exists(format!("{snapshot}/memory")).unwrap()
    });
    send("-TERM", &running);
    let status = end_of(&mut running).unwrap();
    assert!(status.success() || status.signal() == Some(SIGTERM));
    let is_gone = !fs::exists(snapshot).unwrap();
    if !is_gone {
        user.kiln(&["snapshot", "inspect", snapshot]);
    }
    is_gone
}

#[test]
#[ignore = "needs a lab host"]
fn an_interrupted_snapshot_leaves_no_files() {
    let user = User::new();
    let storage = Storage::new("interrupted-snapshot");
    start_large_vm(&user);
    let is_interrupted = (0..MAX_ATTEMPTS).any(|attempt| {
        let snapshot = storage.at(&format!("web-{attempt}"));
        let create = ["snapshot", "create", "web", &snapshot];
        leaves_nothing(&user, &create, &snapshot)
    });
    assert!(is_interrupted);
    assert_eq!(user.inspect("web")["state"], "running");
    let before = user.kiln(&["logs", "web"]);
    wait_until("more output", || user.kiln(&["logs", "web"]) != before);

    // The VM can be saved again, and the snapshot is complete.
    let snapshot = storage.at("later");
    user.kiln(&["snapshot", "create", "web", &snapshot]);
    user.kiln(&["rm", "--force", "web"]);
    user.kiln(&["snapshot", "restore", &snapshot]);
    wait_until_it_counts(&user, "web");
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn an_interrupted_merge_leaves_no_files() {
    let user = User::new();
    let storage = Storage::new("interrupted-merge");
    start_large_vm(&user);
    let [full, changes] = ["full", "changes"].map(|name| storage.at(name));
    user.kiln(&["snapshot", "create", "web", &full]);
    user.kiln(&["snapshot", "create", "--parent", &full, "web", &changes]);
    let is_interrupted = (0..MAX_ATTEMPTS).any(|attempt| {
        let merged = storage.at(&format!("merged-{attempt}"));
        let arguments = ["snapshot", "merge", "--output", &merged];
        let arguments = [&arguments[..], &["--parent", &full, &changes]].concat();
        leaves_nothing(&user, &arguments, &merged)
    });
    assert!(is_interrupted);
    user.kiln(&["rm", "--force", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn an_ignored_signal_does_not_interrupt_a_snapshot() {
    let user = User::new();
    let storage = Storage::new("ignored-signal");
    start_large_vm(&user);
    let snapshot = storage.at("web");
    // A shell ignores SIGINT for the background jobs of a script in the same way.
    let mut creation = ignoring(&user, "INT", &["snapshot", "create", "web", &snapshot]);
    let mut creation = creation.stdout(Stdio::null()).spawn().unwrap();
    wait_until("the snapshot has begun", || {
        fs::exists(format!("{snapshot}/memory")).unwrap()
    });
    send("-INT", &creation);
    assert!(end_of(&mut creation).unwrap().success());
    user.kiln(&["snapshot", "inspect", &snapshot]);
    user.kiln(&["rm", "--force", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_survives_an_ignored_signal() {
    let user = User::new();
    let socket = user.directory.join("api.sock");
    let mut server = ignoring(
        &user,
        "HUP",
        &["serve", "--socket", socket.to_str().unwrap()],
    );
    let mut server = server.spawn().unwrap();
    wait_until("the socket exists", || socket.exists());
    send("-HUP", &server);
    // A process that receives the signal exits within this time.
    thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(server.try_wait().unwrap(), None);
    send("-TERM", &server);
    assert!(end_of(&mut server).unwrap().success());
}

#[test]
#[ignore = "needs a lab host"]
fn an_interrupted_reception_leaves_no_files() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 3\r\n");
    let stream = user.directory.join("stream");
    let mut creation = user.command(&["snapshot", "create", "web", "-"]);
    creation.stdout(File::create(&stream).unwrap());
    assert!(end_of(&mut creation.spawn().unwrap()).unwrap().success());

    let received = user.directory.join("received");
    let mut reception = user.command(&["snapshot", "receive", received.to_str().unwrap()]);
    let mut reception = reception.stdin(Stdio::piped()).spawn().unwrap();
    // The other half never arrives.
    let mut half = fs::read(&stream).unwrap();
    half.truncate(half.len() / 2);
    let input = write_part(reception.stdin.take().unwrap(), half);
    wait_until("the reception has begun", || fs::exists(&received).unwrap());
    send("-TERM", &reception);
    assert_eq!(end_of(&mut reception).unwrap().signal(), Some(SIGTERM));
    assert!(!fs::exists(&received).unwrap());
    drop(input);
    user.kiln(&["rm", "--force", "web"]);
}

/// Returns the first half of a stream with the snapshot of a VM `web`, which is then removed.
fn half_of_stream(user: &User) -> Vec<u8> {
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 3\r\n");
    let mut creation = user.command(&["snapshot", "create", "web", "-"]);
    let mut stream = run_program(&mut creation).unwrap().stdout;
    user.kiln(&["rm", "--force", "web"]);
    stream.truncate(stream.len() / 2);
    stream
}

/// Asks a server to restore a VM from a stream. Returns the connection for the response.
fn request_restore(socket: &Path, stream: &Path) -> UnixStream {
    let body = json!({ "snapshot": { "path": stream } }).to_string();
    let length = body.len();
    let request = format!("POST /v1/vms HTTP/1.1\r\nContent-Length: {length}\r\n\r\n{body}");
    let mut client = UnixStream::connect(socket).unwrap();
    client.write_all(request.as_bytes()).unwrap();
    client
}

/// Waits until a server has opened a stream.
fn wait_until_opened(server: &Child, stream: &Path) {
    let files = format!("/proc/{}/fd", server.id());
    wait_until("the server has opened the stream", || {
        let mut files = fs::read_dir(&files).unwrap().map(Result::unwrap);
        files.any(|file| fs::read_link(file.path()).is_ok_and(|path| path == stream))
    });
}

/// The other half of the stream never arrives, so the creation of the VM does not end.
#[test]
#[ignore = "needs a lab host"]
fn a_killed_restore_leaves_no_process() {
    let user = User::new();
    let half = half_of_stream(&user);
    let mut restore = user.command(&["snapshot", "restore", "-"]);
    let mut restore = restore.stdin(Stdio::piped()).spawn().unwrap();
    let _input = write_part(restore.stdin.take().unwrap(), half);
    let socket = user.directory.join("kiln/web/api.sock");
    wait_until("the process of the VM", || socket.exists());
    restore.kill().unwrap();
    end_of(&mut restore).unwrap();
    // The process would otherwise hold the name of the VM.
    let create = || user.script_command(&["create"], "web", COUNT, &[]);
    wait_until("the name is free", || {
        end_of(&mut create().spawn().unwrap()).unwrap().success()
    });
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_signal_ends_a_server_that_waits_for_a_stream() {
    let user = User::new();
    let half = half_of_stream(&user);
    let [socket, stream] = ["api.sock", "stream"].map(|name| user.directory.join(name));
    let made = Command::new("mkfifo").arg(&stream).status().unwrap();
    assert!(made.success());
    let mut server = user.command(&["serve", "--socket", socket.to_str().unwrap()]);
    let mut server = RunningProgram::start(&mut server).unwrap();
    wait_until("the socket", || socket.exists());
    let _client = request_restore(&socket, &stream);
    wait_until_opened(&server, &stream);
    let input = File::options().write(true).open(&stream).unwrap();
    let _input = write_part(input, half);
    send("-TERM", &server);
    wait_until("the end of the server", || {
        server.try_wait().unwrap().is_some()
    });
    assert!(!socket.exists());
}

#[test]
#[ignore = "needs a lab host"]
fn a_signal_ends_a_server_that_waits_for_the_writer_of_a_stream() {
    let user = User::new();
    let [socket, stream] = ["api.sock", "stream"].map(|name| user.directory.join(name));
    let made = Command::new("mkfifo").arg(&stream).status().unwrap();
    assert!(made.success());
    let mut server = user.command(&["serve", "--socket", socket.to_str().unwrap()]);
    let mut server = RunningProgram::start(&mut server).unwrap();
    wait_until("the socket", || socket.exists());
    let _client = request_restore(&socket, &stream);
    wait_until_opened(&server, &stream);
    send("-TERM", &server);
    wait_until("the end of the server", || {
        server.try_wait().unwrap().is_some()
    });
    assert!(!socket.exists());
}

#[test]
#[ignore = "needs a lab host"]
fn an_interrupted_removal_leaves_no_failed_vm() {
    let user = User::new();
    let names = ["a", "b", "c", "d", "e", "f"];
    let mut interruptions = 0;
    // On a busy host, a removal can end before its signal arrives.
    for round in 0..20 {
        if round >= 5 && interruptions > 0 {
            break;
        }
        for name in names {
            user.run_script(&["run", "--detach"], name, "busybox sleep 1000");
        }
        let mut removal = user.command(&[&["rm", "--force"], &names[..]].concat());
        let mut removal = removal.spawn().unwrap();
        // The signal arrives while one of the other VMs is being removed.
        wait_until("the first VM is removed", || {
            !fs::exists(user.directory.join("kiln/a")).unwrap()
        });
        send("-TERM", &removal);
        if end_of(&mut removal).unwrap().signal() == Some(SIGTERM) {
            interruptions += 1;
        }
        for (name, state) in user.list() {
            assert_eq!(state, "running", "{name}");
            user.kiln(&["rm", "--force", &name]);
        }
        user.expect_no_vms();
    }
    assert!(interruptions > 0);
}
