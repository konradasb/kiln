//! Integration tests of crashes: Kiln prints a report and exits, regardless of the time of the
//! crash. A file at its size limit does not cause a crash. `crates/kiln-crash-report` tests each
//! type of crash.
#![cfg(target_os = "linux")]

use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{fs, thread};

use kiln_lab_files::{end_of, is_met_within, kiln_program, lab_kernel, lab_root_disk, run_program};
use kiln_test_files::TestDirectory;

use rustix::process::{Pid, Signal, kill_process};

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

/// After about 100 ms, a VM has all devices and threads, and its guest prints output.
#[test]
#[ignore = "needs a lab host"]
fn a_fatal_signal_ends_kiln_during_startup_and_later() {
    // A killed process leaves its files in the runtime directory.
    let directory = TestDirectory::new("crashes");
    let arguments = arguments("while true; do echo COUNT; done");
    let mut told = 0;
    for round in 0..40 {
        let mut kiln = Command::new(&arguments[0]);
        kiln.args(&arguments[1..]).stdin(Stdio::null());
        kiln.env("XDG_RUNTIME_DIR", &*directory);
        let mut kiln = kiln
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(round * 5));
        kill_process(Pid::from_child(&kiln), Signal::SEGV).unwrap();
        // A signal in the first milliseconds, or later on a busy host, can precede the installation
        // of the signal handler. It then ends the process without a report. The Rust runtime also
        // has a handler, from its own start until then, which ignores the first signal that another
        // process sends.
        let is_early = round < 20;
        let has_exited = || kiln.try_wait().unwrap().is_some();
        if is_early && !is_met_within(Duration::from_secs(1), has_exited) {
            kill_process(Pid::from_child(&kiln), Signal::SEGV).unwrap();
        }
        let status = end_of(&mut kiln).unwrap();
        let mut error = String::new();
        let mut stream = kiln.stderr.take().unwrap();
        stream.read_to_string(&mut error).unwrap();
        if status.signal() == Some(11) && is_early {
            assert_eq!(error, "");
            continue;
        }
        assert_eq!(status.code(), Some(139), "{round}: {status}: {error}");
        assert!(error.starts_with("error: Kiln was ended by SIGSEGV"));
        assert_eq!(error.lines().count(), 3, "{error}");
        told += 1;
    }
    assert!(told >= 20, "{told}");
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
        shell
            .args([&limit_kib.to_string(), &kiln])
            .stdin(Stdio::null());
        let output = run_program(&mut shell).unwrap();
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
    let directory = TestDirectory::new("full-file");
    let files = ["serial", "standard"].map(|name| directory.join(name));
    let guest = arguments("busybox seq 13000; busybox stty sane; echo LAST; busybox reboot -f");
    let to_file = format!("--serial=output=file,path={}", files[0].display());
    for (serial, output) in [
        (Some(to_file), Stdio::null()),
        (None, {
            let file = fs::File::create(&files[1]).unwrap();
            file.into()
        }),
    ] {
        let mut kiln = Command::new("sh");
        // 64 blocks of 512 or 1024 bytes, depending on the shell.
        kiln.args(["-c", "ulimit -f 64; exec \"$@\"", "sh"]);
        kiln.args(&guest).args(serial).stdin(Stdio::null());
        let mut kiln = kiln.stdout(output).stderr(Stdio::piped()).spawn().unwrap();
        let status = end_of(&mut kiln).unwrap();
        let mut error = String::new();
        let mut stream = kiln.stderr.take().unwrap();
        stream.read_to_string(&mut error).unwrap();
        println!("{status}: {error}");
        assert_eq!(status.code(), Some(0), "{status}: {error}");
        assert!(!error.contains("crashed"), "{error}");
    }
    for file in files {
        let size = fs::metadata(&file).unwrap().len();
        assert!((32 << 10..=64 << 10).contains(&size), "{size}");
    }
}
