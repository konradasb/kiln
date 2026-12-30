//! Tests of guests that shut down during a snapshot.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use kiln_lab_files::{end_of, lab_kernel, lab_root_disk, output_of, wait_until};
use rustix::process::{Pid, Signal, kill_process};

use crate::user::{Storage, User};

/// The vsock port on which init in the root filesystem of the lab accepts commands.
const COMMAND_PORT: u32 = 1024;

/// The time limit for each read from the guest.
const READ_TIMEOUT: Duration = Duration::from_secs(180);

/// Runs a command in the guest, and returns its output and exit code.
fn ask(socket: &Path, command: &str) -> String {
    let mut stream = None;
    wait_until("init runs commands", || {
        let connection = UnixStream::connect(socket).unwrap();
        connection.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
        let mut connection = BufReader::new(connection);
        writeln!(connection.get_ref(), "connect {COMMAND_PORT}").unwrap();
        let mut answer = String::new();
        connection.read_line(&mut answer).unwrap();
        let is_connected = answer == "connected\n";
        stream = Some(connection);
        is_connected
    });
    let mut stream = stream.unwrap();
    writeln!(stream.get_ref(), "{command}").unwrap();
    stream.get_ref().shutdown(Shutdown::Write).unwrap();
    let mut output = String::new();
    stream.read_to_string(&mut output).unwrap();
    output
}

/// The process of the VM exits after the shutdown of its guest, but not before the client has
/// received its response.
#[test]
#[ignore = "needs a lab host"]
fn a_guest_shutdown_during_the_copy_does_not_fail_the_snapshot() {
    let user = User::new();
    let at = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    // The copy must take some time.
    let storage = Storage::new("ending-guest");
    let (base, snapshot) = (storage.at("base"), storage.at("snapshot"));
    File::create(&base).unwrap().set_len(64 << 20).unwrap();
    let socket = at("vsock");
    let mut run = user.command(&[
        "run",
        "--name=web",
        "--memory=128MiB",
        "--serial=none",
        "--extra-arguments=init=/sbin/init",
        &format!("--kernel={}", lab_kernel().display()),
        &format!("--disk=read_only=true,path={}", lab_root_disk().display()),
        &format!("--disk=path={base},temporary_overlay={}", storage.path()),
        &format!("--vsock={socket}"),
    ]);
    let mut run = run.spawn().unwrap();
    let socket = Path::new(&socket);
    wait_until("the VM exists", || UnixStream::connect(socket).is_ok());
    let filled = ask(socket, "busybox dd if=/dev/zero of=/dev/vdb bs=1M 2>&1");
    assert!(filled.contains("64+0 records out"), "{filled}");
    // The memory of a paused VM is copied in one step, and the VM cannot be resumed before the end
    // of the copy.
    user.kiln(&["pause", "web"]);
    let mut creation = user.command(&["snapshot", "create", "web", &snapshot]);
    let creation = creation.stdout(Stdio::piped()).stderr(Stdio::piped());
    let creation = creation.spawn().unwrap();
    let memory = format!("{snapshot}/memory");
    wait_until("the snapshot has begun", || {
        fs::metadata(&memory).is_ok_and(|memory| memory.len() > 0)
    });
    wait_until("the guest runs again", || {
        user.try_kiln(&["resume", "web"]).code == Some(0)
    });
    let command = "(busybox usleep 10000; busybox poweroff -f) >/dev/null 2>&1 &";
    ask(socket, command);
    let created = output_of(creation).unwrap();
    let error = String::from_utf8(created.stderr).unwrap();
    assert!(created.status.success(), "{error}");
    let created = String::from_utf8(created.stdout).unwrap();
    assert!(end_of(&mut run).unwrap().success());

    let inspected = user.kiln(&["snapshot", "inspect", &snapshot]);
    assert!(inspected.contains(created.trim()), "{inspected}");
    user.expect_no_vms();
}

/// Nothing listens to the power button at the start of a guest. The first request is lost, and Kiln
/// repeats it instead of killing the VM at the time limit.
#[test]
#[ignore = "needs a lab host"]
fn a_guest_that_ignores_the_first_request_shuts_down() {
    let user = User::new();
    let script = "busybox sleep 2; exec 3</dev/input/event0; \
                  busybox head -c 1 <&3 >/dev/null; busybox poweroff -f";
    let kernel = format!("--kernel={}", lab_kernel().display());
    let disk = format!("--disk=read_only=true,path={}", lab_root_disk().display());
    let init = format!("--extra-arguments=init=/bin/sh -- -c \"{script}\"");
    let log = user.directory.join("console.log");
    let serial = format!("--serial=output=file,path={}", log.display());
    let arguments = ["--name=web", &kernel, &disk, &init, &serial];

    user.kiln(&[&["run", "--detach"][..], &arguments].concat());
    // The output contains an error if the VM was killed.
    user.kiln(&["stop", "--timeout=30", "web"]);
    user.kiln(&["rm", "web"]);
    fs::remove_file(&log).unwrap();

    let mut run = user.command(&[&["run"][..], &arguments].concat());
    run.args(["--set=lifecycle.shutdown_timeout_ms=30000"]);
    let run = run.stdout(Stdio::piped()).stderr(Stdio::piped());
    let run = run.spawn().unwrap();
    wait_until("the guest starts", || {
        fs::read_to_string(&log).is_ok_and(|log| log.contains("Linux version"))
    });
    let process = Pid::from_child(&run);
    kill_process(process, Signal::TERM).unwrap();
    let output = output_of(run).unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("shutting down the guest"), "{error}");
    assert!(!error.contains("was killed"), "{error}");
    user.expect_no_vms();
}
