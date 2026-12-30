//! Integration tests of crashes: Kiln prints a report and exits, regardless of the time of the
//! crash. A file at its size limit does not cause a crash. `crates/kiln-crash-report` tests each
//! type of crash.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use kiln_lab_files::{kiln_program, lab_kernel, lab_root_disk};

use rustix::process::{Pid, Signal, kill_process};

/// Maximum time until a process exits. A deadlocked process never exits.
/// The guest prints up to 75 kB, which takes 17 seconds with nested virtualization, and several
/// times as long during other tests.
const DEADLINE: Duration = Duration::from_secs(180);

/// A private runtime directory. A killed process leaves its files there. It is removed on drop.
struct RuntimeDirectory(PathBuf);

impl RuntimeDirectory {
    fn new() -> Self {
        let path = env::temp_dir().join(format!("kiln-crashes-{}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for RuntimeDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The arguments of `kiln run` for a Linux guest with this shell command.
fn arguments(command: &str) -> Vec<String> {
    vec![
        kiln_program().display().to_string(),
        "run".to_owned(),
        format!("--kernel={}", lab_kernel().display()),
        format!("--disk=read_only=true,path={}", lab_root_disk().display()),
        format!("--extra-arguments=init=/bin/sh -- -c \"{command}\""),
    ]
}

/// Waits until a process exits. Returns `None` if it is still running after `limit`.
fn exit_within(limit: Duration, process: &mut Child) -> Option<ExitStatus> {
    let started = Instant::now();
    loop {
        let status = process.try_wait().unwrap();
        if status.is_some() || started.elapsed() > limit {
            return status;
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// Waits until a process exits.
#[track_caller]
fn end_of(process: &mut Child) -> ExitStatus {
    let status = exit_within(DEADLINE, process);
    if status.is_none() {
        process.kill().unwrap();
    }
    assert!(status.is_some(), "the process did not exit");
    status.unwrap()
}

/// After about 100 ms, a VM has all devices and threads, and its guest prints output.
#[test]
#[ignore = "needs a lab host"]
fn a_fatal_signal_ends_kiln_during_startup_and_later() {
    let directory = RuntimeDirectory::new();
    let arguments = arguments("while true; do echo COUNT; done");
    let mut told = 0;
    for round in 0..40 {
        let mut kiln = Command::new(&arguments[0]);
        kiln.args(&arguments[1..]).stdin(Stdio::null());
        kiln.env("XDG_RUNTIME_DIR", &directory.0);
        let mut kiln = kiln
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(round * 5));
        kill_process(Pid::from_child(&kiln), Signal::SEGV).unwrap();
        // A signal in the first milliseconds can precede the installation of the signal handler. It
        // then ends the process without a report. The Rust runtime also has a handler, from its own
        // start until then, which ignores the first signal that another process sends.
        let is_early = round < 4;
        if is_early && exit_within(Duration::from_secs(1), &mut kiln).is_none() {
            kill_process(Pid::from_child(&kiln), Signal::SEGV).unwrap();
        }
        let status = end_of(&mut kiln);
        let mut error = String::new();
        let mut stream = kiln.stderr.take().unwrap();
        stream.read_to_string(&mut error).unwrap();
        if status.signal() == Some(11) && is_early {
            continue;
        }
        assert_eq!(status.code(), Some(139), "{round}: {status}: {error}");
        assert!(error.starts_with("error: Kiln was ended by SIGSEGV"));
        assert_eq!(error.lines().count(), 3, "{error}");
        told += 1;
    }
    assert!(told >= 36, "{told}");
}

/// Limits the private writable memory of a process. Under the lowest limits, the kernel cannot load
/// the program, and kills it with `SIGSEGV` before its first instruction. The limit then rises
/// until the program succeeds, because the size of its data depends on the build.
#[test]
#[ignore = "needs a lab host"]
fn a_failed_allocation_ends_kiln_with_a_report() {
    let kiln = arguments("").remove(0);
    let mut reports = 0;
    let mut is_sufficient = false;
    for limit_kib in (300..=100_000).step_by(100) {
        let mut shell = Command::new("sh");
        shell.args(["-c", "ulimit -d $1; exec \"$2\" config schema", "sh"]);
        shell.args([&limit_kib.to_string(), &kiln]);
        let output = shell.output().unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        if output.status.success() {
            is_sufficient = true;
            break;
        }
        if output.status.signal() == Some(11) && error.is_empty() {
            continue;
        }
        println!("{limit_kib} KiB: {}: {error}", output.status);
        assert_eq!(output.status.code(), Some(134));
        assert!(error.starts_with("error: Kiln ended: an allocation of "));
        assert_eq!(error.lines().count(), 3);
        reports += 1;
    }
    assert!(is_sufficient, "the program fails under every limit");
    assert!(reports > 0, "no limit caused a failed allocation");
}

/// Linux sends `SIGXFSZ` to a thread that exceeds the file size limit of its process. The default
/// action terminates the process.
#[test]
#[ignore = "needs a lab host"]
fn a_vm_continues_when_its_output_file_reaches_the_size_limit() {
    let path = env::temp_dir().join(format!("kiln-full-file-{}", process::id()));
    let guest = arguments("busybox seq 13000; busybox stty sane; echo LAST; busybox reboot -f");
    let to_file = format!("--serial=output=file,path={}", path.display());
    for (serial, output) in [
        (Some(to_file), Stdio::null()),
        (None, {
            let file = fs::File::create(path.with_extension("standard")).unwrap();
            file.into()
        }),
    ] {
        let mut kiln = Command::new("sh");
        // 64 blocks of 512 or 1024 bytes, depending on the shell.
        kiln.args(["-c", "ulimit -f 64; exec \"$@\"", "sh"]);
        kiln.args(&guest).args(serial).stdin(Stdio::null());
        let mut kiln = kiln.stdout(output).stderr(Stdio::piped()).spawn().unwrap();
        let status = end_of(&mut kiln);
        let mut error = String::new();
        let mut stream = kiln.stderr.take().unwrap();
        stream.read_to_string(&mut error).unwrap();
        println!("{status}: {error}");
        assert_eq!(status.code(), Some(0), "{status}: {error}");
        assert!(!error.contains("crashed"), "{error}");
    }
    for file in [path.clone(), path.with_extension("standard")] {
        let size = fs::metadata(&file).unwrap().len();
        fs::remove_file(&file).unwrap();
        assert!((32 << 10..=64 << 10).contains(&size), "{size}");
    }
}
