//! Integration tests of `kiln run` with Linux guests.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod terminals;
mod unread_output;

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::process::{Command, Output, Stdio};

use kiln_lab_files::{
    LimitedReader, end_of, kiln_program, lab_kernel, lab_root_disk, run_program, wait_until,
};
use kiln_test_files::TestDirectory;
use rustix::fs::OFlags;

/// The kernel command line of a guest with `/bin/sh` as init.
const SHELL: &str = "init=/bin/sh";

/// Returns `kiln run` with the kernel of the lab.
fn kiln_run() -> Command {
    let mut command = Command::new(kiln_program());
    command.arg("run");
    command.arg("--kernel").arg(lab_kernel());
    command
}

/// Returns `kiln run` with the kernel and the root filesystem of the lab.
fn kiln_run_with_root() -> Command {
    let mut disk = std::ffi::OsString::from("read_only=true,path=");
    disk.push(lab_root_disk());
    let mut command = kiln_run();
    command.arg("--disk").arg(disk);
    command
}

/// Returns the output of a program, and checks its exit code.
fn printed(output: &Output, expected_code: i32) -> (String, String) {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let (standard, error) = (text(&output.stdout), text(&output.stderr));
    println!("{standard}\n{error}");
    assert_eq!(
        output.status.code(),
        Some(expected_code),
        "{}",
        output.status
    );
    (standard, error)
}

#[test]
#[ignore = "needs a lab host"]
fn guest_shutdown_exits_successfully() {
    let mut command = kiln_run_with_root();
    // `stty` waits until the console has printed all output. Linux does not wait for this when init
    // exits.
    command.args(["--cpus=2", "--memory=256MiB"]);
    command.args([
        "--extra-arguments",
        "init=/bin/sh -- -c \"echo HELLO; busybox stty sane; busybox reboot -f\"",
    ]);
    let (output, error) = printed(&run_program(command.stdin(Stdio::null())).unwrap(), 0);
    assert!(output.contains("\nHELLO\r\n"));
    assert_eq!(error, "");
}

#[test]
#[ignore = "needs a lab host"]
fn a_spec_file_is_combined_with_options() {
    let directory = TestDirectory::new("run");
    let file = directory.join("vm.toml");
    let text = "serial = { output = 'file', path = 'console.log' }\nmemory.size = '256MiB'\n";
    fs::write(&file, text).unwrap();
    let mut command = kiln_run();
    command.arg("-f").arg(&file).stdin(Stdio::null());
    let result = run_program(&mut command);
    // A relative path in the spec file is relative to the directory of the file.
    let console = fs::read_to_string(directory.join("console.log"));
    let (output, error) = printed(&result.unwrap(), 10);
    assert_eq!(output, "");
    assert!(error.contains("KILN-E0907"), "{error}");
    assert!(console.unwrap().contains("Unable to mount root fs"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_created_fifo_receives_the_console_output() {
    let directory = TestDirectory::new("fifo");
    let path = directory.join("console");
    let mut command = kiln_run_with_root();
    command.arg(format!("--serial=output=fifo,path={}", path.display()));
    command.args([
        "--extra-arguments",
        "init=/bin/sh -- -c \"echo HELLO; busybox stty sane; busybox reboot -f\"",
    ]);
    let mut kiln = command.stdin(Stdio::null()).spawn().unwrap();
    wait_until("the FIFO", || path.exists());
    let mut output = String::new();
    // Without this flag, the test would wait here for a process that never opens the FIFO.
    let is_nonblocking = OFlags::NONBLOCK.bits().try_into().unwrap();
    let mut options = File::options();
    let fifo = options.read(true).custom_flags(is_nonblocking).open(&path);
    let mut fifo = LimitedReader::new(fifo.unwrap());
    fifo.read_to_string(&mut output).unwrap();
    assert!(end_of(&mut kiln).unwrap().success());
    assert!(output.starts_with("[    0.000000] "), "{output}");
    assert!(output.contains("\nHELLO\r\n"), "{output}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_managed_network_is_removed_with_a_killed_vm() {
    let kiln = kiln_run_with_root();
    // The host is a private network namespace.
    let mut command = Command::new("unshare");
    // Without the trap, a VM that outlives a failed script would keep the output of the script
    // open.
    let script = "left() { ip -o link; nft list ruleset; }; \
        \"$@\" </dev/null & \
        trap \"kill -9 $! 2>/dev/null\" EXIT; \
        until left | grep -q 'kiln.*UP'; do kill -0 $! || exit 3; sleep 0.02; done; \
        left | grep -q 'table ip kiln' || exit 4; \
        kill -9 $!; wait $!; \
        for attempt in $(seq 100); do left | grep -q kiln || exit 0; sleep 0.05; done; \
        left; exit 5";
    command.args(["--net", "sh", "-c", script, "sh"]);
    command.arg(kiln.get_program()).args(kiln.get_args());
    command.args(["--net", "--extra-arguments", SHELL]);
    // After Kiln is killed, its runtime files remain until the VM is removed.
    let directory = TestDirectory::new("killed");
    let result = run_program(command.env("XDG_RUNTIME_DIR", &*directory));
    printed(&result.unwrap(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn missing_network_privileges_are_reported() {
    let kiln = kiln_run();
    let mut command = Command::new("setpriv");
    command.args(["--bounding-set=-all", "--inh-caps=-all"]);
    command.arg(kiln.get_program()).args(kiln.get_args());
    let result = run_program(command.arg("--net").stdin(Stdio::null()));
    let (_, error) = printed(&result.unwrap(), 1);
    assert!(error.contains("KILN-E0411"));
    assert!(error.contains("CAP_NET_ADMIN and CAP_SYS_ADMIN"));
}

// aarch64 has no triple faults.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn a_guest_crash_has_a_distinct_exit_code() {
    // With `reboot=t`, Linux restarts through a triple fault.
    let mut command = kiln_run_with_root();
    command.args(["--arguments", "console=ttyS0 root=/dev/vda ro reboot=t"]);
    command.args([
        "--extra-arguments",
        "init=/bin/sh -- -c \"busybox reboot -f\"",
    ]);
    let (_, error) = printed(&run_program(command.stdin(Stdio::null())).unwrap(), 10);
    assert!(error.contains("KILN-E0902"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_with_all_devices_removes_its_files() {
    let directory = TestDirectory::new("devices");
    let data = directory.join("data.img");
    File::create(&data).unwrap().set_len(1 << 20).unwrap();
    let kiln = kiln_run_with_root();
    // The tap device is in a private network namespace.
    let mut command = Command::new("unshare");
    let script = "ip tuntap add tap0 mode tap vnet_hdr && ip link set tap0 up && exec \"$@\"";
    command.args(["--net", "sh", "-c", script, "sh"]);
    command.arg(kiln.get_program()).args(kiln.get_args());
    command.args(["--net=tap0", "--disk=data.img", "--vsock=vm.sock"]);
    command.arg("--extra-arguments");
    command.arg(
        "init=/bin/sh -- -c \"busybox ifconfig eth0 up; \
         echo KILN | dd of=/dev/vdb conv=fsync; busybox ls /dev; busybox stty sane; busybox reboot -f\"",
    );
    command.current_dir(&directory).stdin(Stdio::null());
    let result = run_program(&mut command);
    let left: Vec<_> = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    let (output, error) = printed(&result.unwrap(), 0);
    assert!(output.contains("vsock"));
    assert_eq!(error, "");
    assert!(fs::read(&data).unwrap().starts_with(b"KILN\n"));
    assert_eq!(left, ["data.img"]);
}

#[test]
#[ignore = "needs a lab host"]
fn invalid_options_are_reported_before_the_start() {
    let output_with =
        |arguments: &[&str]| run_program(kiln_run().args(arguments).stdin(Stdio::null())).unwrap();
    let (_, error) = printed(&output_with(&["--memory=5000B"]), 2);
    assert!(error.contains("KILN-E0205"));
    let (_, error) = printed(&output_with(&["--disk=/nowhere"]), 1);
    assert!(error.contains("KILN-E0401"));
    // A detached VM with `on_stop=exit` could not report its exit status.
    let (_, error) = printed(
        &output_with(&["--detach", "--set=lifecycle.on_stop=exit"]),
        2,
    );
    assert!(error.contains("KILN-E0205"), "{error}");
}
