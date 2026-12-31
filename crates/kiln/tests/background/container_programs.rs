//! Tests of the programs of container images in the foreground.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdout, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use kiln_lab_files::{
    LimitedReader, end_of, lab_directory, lab_image_layer, lab_kernel, output_of, wait_until,
};
use kiln_oci_image::verification::MemoryImage;
use kiln_registry::verification::{TestRegistry, serve_image};
use kiln_test_files::TestDirectory;
use kiln_unified_kernel::files::efi_program;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::json;

use crate::images::{IMAGE, import, vms_with_files};
use crate::user::{Outcome, User};

/// Runs a shell script in a new VM.
fn run(user: &User, flags: &[&str], script: &str) -> Outcome {
    user.try_kiln(&[&["run"], flags, &[IMAGE, "sh", "-c", script]].concat())
}

/// Checks the end of a program, and that nothing remains of its VM.
fn expect(user: &User, outcome: &Outcome, code: i32, output: &str) {
    assert_eq!(
        (outcome.code, &*outcome.output),
        (Some(code), output),
        "{outcome:?}"
    );
    user.expect_no_vms();
    assert_eq!(vms_with_files(user), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn an_unprivileged_user_runs_a_program() {
    let user = User::unprivileged();
    import(&user, &json!({ "Cmd": ["echo", "from the image"] }));
    let outcome = user.try_kiln(&["run", IMAGE]);
    expect(&user, &outcome, 0, "from the image\n");
    assert_eq!(outcome.error, "");
    // The streams are separate, and contain no messages of the kernel.
    let outcome = run(&user, &[], "echo output; echo error >&2; exit 7");
    expect(&user, &outcome, 7, "output\n");
    assert_eq!(outcome.error, "error\n");
    let outcome = run(&user, &[], "kill -KILL $$");
    expect(&user, &outcome, 137, "");
    // An archive needs no import.
    let archive = user.directory.join("image.tar");
    let outcome = user.try_kiln(&["run", archive.to_str().unwrap(), "echo", "again"]);
    expect(&user, &outcome, 0, "again\n");
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_of_a_vm_in_the_foreground_can_be_started_again() {
    let user = User::new();
    import(&user, &json!({}));
    let how = ["run", "--name=web", "--set=lifecycle.forkable=true"];
    let program = [IMAGE, "sh", "-c", "echo READY; exec sleep 1000"];
    let mut command = user.command(&[&how[..], &program].concat());
    let mut kiln = command.stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    let output = kiln.stdout.take().unwrap();
    BufReader::new(output).read_line(&mut line).unwrap();
    assert_eq!(line, "READY\n");
    user.kiln(&["fork", "web"]);
    user.kiln(&["rm", "--force", "web"]);
    end_of(&mut kiln).unwrap();
    user.kiln(&["stop", "--force", "web-1"]);
    user.kiln(&["start", "web-1"]);
    assert_eq!(
        user.kiln(&["exec", "web-1", "--", "echo", "again"]),
        "again\n"
    );
    user.kiln(&["rm", "--force", "web-1"]);
    user.expect_no_vms();
    assert_eq!(vms_with_files(&user), 0);
}

/// The initramfs contains the command and the environment of the program. That of a new VM with the
/// same name must not replace it.
#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_of_a_vm_in_the_foreground_has_its_initramfs() {
    let user = User::new();
    import(&user, &json!({}));
    let script = "echo READY; exec sleep 1000";
    let (mut kiln, _output) = start(&user, &["--name=web"], script);
    let files = user.directory.join("images/vms");
    let original = fs::read(files.join("web/initramfs.cpio")).unwrap();
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web", snapshot]);
    user.kiln(&["rm", "--force", "web"]);
    end_of(&mut kiln).unwrap();
    assert_eq!(vms_with_files(&user), 0);
    user.kiln(&["run", "--detach", "--name=web", IMAGE, "sleep", "1000"]);
    user.kiln(&["snapshot", "restore", snapshot, "--name=restored"]);
    let restored = fs::read(files.join("restored/initramfs.cpio")).unwrap();
    assert_eq!(restored, original);
    user.kiln(&["stop", "--force", "restored"]);
    user.kiln(&["start", "restored"]);
    let again = ["exec", "restored", "--", "echo", "again"];
    assert_eq!(user.kiln(&again), "again\n");
    user.kiln(&["rm", "--force", "web", "restored"]);
    assert_eq!(vms_with_files(&user), 0);
}

/// Such a VM has no record in the image store, which several runtime directories can share.
#[test]
#[ignore = "needs a lab host"]
fn another_runtime_directory_keeps_the_files_of_a_vm_in_the_foreground() {
    let user = User::new();
    import(&user, &json!({}));
    let script = "echo READY; exec sleep 1000";
    let (mut kiln, _output) = start(&user, &["--name=web"], script);
    let initramfs = user.directory.join("images/vms/web/initramfs.cpio");
    let original = fs::read(&initramfs).unwrap();
    let service = TestDirectory::new("service");
    for (arguments, code) in [
        (&["rm", "web"][..], "KILN-E0403"),
        (&["run", "--name=web", IMAGE, "true"], "KILN-E0305"),
    ] {
        let mut command = user.command(arguments);
        command.env("XDG_RUNTIME_DIR", &*service);
        let outcome = Outcome::of(command);
        assert!(outcome.error.contains(code), "{outcome:?}");
        assert_eq!(fs::read(&initramfs).unwrap(), original);
    }
    user.kiln(&["rm", "--force", "web"]);
    end_of(&mut kiln).unwrap();
    assert_eq!(vms_with_files(&user), 0);
}

/// An unprivileged user without an image needs only one command.
#[test]
#[ignore = "needs a lab host"]
fn a_missing_image_is_pulled_before_its_program_runs() {
    let image = MemoryImage::new(&[fs::read(lab_image_layer()).unwrap()]);
    let registry = TestRegistry::start(move |request| serve_image(&image, request));
    let user = User::unprivileged();
    let name = format!("{}/app:1", registry.host());
    let outcome = user.try_kiln(&["run", &name, "echo", "from the registry"]);
    expect(&user, &outcome, 0, "from the registry\n");
    // Standard error is not a terminal, so it has no progress.
    assert_eq!(outcome.error, "");
    let requests = registry.requests().len();
    let outcome = user.try_kiln(&["run", &name, "echo", "again"]);
    expect(&user, &outcome, 0, "again\n");
    assert_eq!(registry.requests().len(), requests);
    let outcome = user.try_kiln(&["run", "127.0.0.1:1/app", "true"]);
    expect(&user, &outcome, 125, "");
    assert!(outcome.error.contains("KILN-E1110"), "{outcome:?}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_program_has_the_configuration_of_its_image() {
    let user = User::new();
    let settings = json!({
        "Entrypoint": ["sh", "-c"],
        "Cmd": ["busybox id; pwd; echo $GREETING $EMPTY-$HOME; hostname"],
        "Env": ["GREETING=hello world", "EMPTY="],
        "User": "app",
        "WorkingDir": "/new/directory",
    });
    import(&user, &settings);
    let outcome = user.try_kiln(&["run", "--name=web", IMAGE]);
    let expected = "uid=1000(app) gid=1000(app) groups=77(extra),1000(app)\n\
        /new/directory\nhello world -/home/app\nweb\n";
    expect(&user, &outcome, 0, expected);

    let flags = [
        "run",
        "--user=4000:staff",
        "--workdir=/tmp",
        "--env=GREETING=changed",
        "--env=KILN_IMAGES",
        "--hostname=db.example",
        IMAGE,
        "busybox id; pwd; echo $GREETING $EMPTY-$HOME; hostname; echo $KILN_IMAGES",
    ];
    let outcome = user.try_kiln(&flags);
    let images = user.directory.join("images");
    let expected = format!(
        "uid=4000 gid=50(staff) groups=50(staff)\n/tmp\nchanged -/\ndb.example\n{}\n",
        images.display()
    );
    expect(&user, &outcome, 0, &expected);
    let outcome = user.try_kiln(&["run", "--entrypoint=echo", IMAGE, "-n", "$HOME"]);
    expect(&user, &outcome, 0, "$HOME");
}

/// Many images leave `/root` as the working directory, also for another user.
#[test]
#[ignore = "needs a lab host"]
fn a_program_can_start_in_a_directory_that_its_user_cannot_enter() {
    let user = User::new();
    import(&user, &json!({}));
    user.kiln(&["run", "--detach", "--name=web", IMAGE, "sleep", "1000"]);
    let prepare = "mkdir -m 700 /private; mkdir -m 700 /own; busybox chown app /own";
    user.kiln(&["exec", "web", "--", "sh", "-c", prepare]);
    for directory in ["/private", "/own"] {
        let how = ["exec", "--user=app", "--directory", directory, "web", "--"];
        let command = ["sh", "-c", "pwd; busybox id -u"];
        let output = user.kiln(&[&how[..], &command].concat());
        assert_eq!(output, format!("{directory}\n1000\n"));
    }
    user.kiln(&["rm", "--force", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn the_text_of_an_image_reaches_no_shell_and_no_kernel() {
    let user = User::new();
    let text = "-- init=/bin/sh $(reboot) `reboot` ;\" \\ \u{1b}[31m \n root=/dev/null";
    let settings = json!({
        "Entrypoint": ["echo", "-n", text],
        "Env": ["init=/bin/sh", "TEXT=console=null"],
    });
    import(&user, &settings);
    expect(&user, &user.try_kiln(&["run", IMAGE]), 0, text);
    let outcome = user.try_kiln(&["run", "--entrypoint=cat", IMAGE, "/proc/cmdline"]);
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
    assert!(!outcome.output.contains("null"), "{outcome:?}");
    assert!(!outcome.output.contains("/bin/sh"), "{outcome:?}");
}

/// The initramfs and the command line in the kernel file belong to another system.
#[test]
#[ignore = "needs a lab host"]
fn an_image_uses_only_the_kernel_of_a_unified_kernel_image() {
    let user = User::new();
    import(&user, &json!({}));
    let kernel = if cfg!(target_arch = "x86_64") {
        lab_directory().join("guest/bzImage-x86_64")
    } else {
        lab_kernel()
    };
    let kernel = fs::read(kernel).unwrap();
    let sections = [
        (".cmdline", &b"root=/dev/nowhere rdinit=/nowhere"[..]),
        (".initrd", b"not an initramfs"),
        (".linux", &kernel),
    ];
    let file = user.directory.join("linux.efi");
    fs::write(&file, efi_program(b"MZ", &sections)).unwrap();
    let kernel = format!("--kernel={}", file.display());
    let flags = [&kernel, "--extra-arguments=kiln.test=user"];
    let outcome = run(&user, &flags, "cat /proc/cmdline");
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
    assert!(!outcome.output.contains("nowhere"), "{outcome:?}");
    let own = "loglevel=1 kiln.test=user";
    assert!(outcome.output.contains(own), "{outcome:?}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_has_the_files_of_a_container() {
    let user = User::new();
    import(&user, &json!({}));
    let script = "busybox cut -d ' ' -f 2,3 /proc/mounts; \
        test -c /dev/null && test -L /dev/fd && echo written >/dev/stdout; \
        busybox touch /run/file /tmp/file /dev/shm/file && echo writable; \
        busybox cat /etc/hostname /etc/hosts; ulimit -n";
    let outcome = run(&user, &["--name=web"], script);
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
    for text in [
        "/ ext4\n",
        "/proc proc\n",
        "/sys sysfs\n",
        "/sys/fs/cgroup cgroup2\n",
        "/dev devtmpfs\n",
        "/dev/pts devpts\n",
        "/dev/shm tmpfs\n",
        "written\nwritable\nweb\n",
        "127.0.0.1\tlocalhost",
        "\n1024\n",
    ] {
        assert!(outcome.output.contains(text), "{text}: {outcome:?}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_has_a_network() {
    let user = User::new();
    import(&user, &json!({}));
    let script = "ip -4 address show eth0; ip route; cat /etc/resolv.conf";
    let outcome = run(&user, &["--net", "--"], script);
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
    for text in [
        "inet 198.18.0.2/30 ",
        "default via 198.18.0.1 dev eth0",
        "nameserver ",
    ] {
        assert!(outcome.output.contains(text), "{text}: {outcome:?}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_program_that_cannot_start_is_reported() {
    let user = User::new();
    import(&user, &json!({}));
    for (arguments, code, text) in [
        (&["run", IMAGE, "absent"][..], 127, "`absent`"),
        (&["run", IMAGE, "/etc/passwd"], 126, "/etc/passwd"),
        (&["run", "--user=nobody", IMAGE, "true"], 127, "nobody"),
    ] {
        let outcome = user.try_kiln(arguments);
        expect(&user, &outcome, code, "");
        assert!(outcome.error.contains("KILN-E0911"), "{outcome:?}");
        assert!(outcome.error.contains(text), "{outcome:?}");
    }
    user.expect_failure(&["run", IMAGE], 125, "KILN-E1102");
    let absent = ["run", "--pull=never", "absent", "true"];
    user.expect_failure(&absent, 125, "KILN-E1101");
}

#[test]
#[ignore = "needs a lab host"]
fn orphans_are_reaped() {
    let user = User::new();
    import(&user, &json!({}));
    // The shell in the background exits first, so the init process receives its child.
    let script = "sh -c 'busybox sleep 0.1 &'; busybox sleep 0.5; \
        busybox ps -o stat,comm | busybox grep -c '^Z'; exit 0";
    let outcome = run(&user, &[], script);
    // Without the output of `ps`, the count would be zero too.
    assert_eq!(outcome.error, "", "{outcome:?}");
    expect(&user, &outcome, 0, "0\n");
}

/// Starts a script without input, and waits until it has printed `READY`.
fn start(
    user: &User,
    flags: &[&str],
    script: &str,
) -> (Child, BufReader<LimitedReader<ChildStdout>>) {
    start_with_input(user, flags, script, Stdio::null())
}

/// Starts a script with an input, and waits until it has printed `READY`.
fn start_with_input(
    user: &User,
    flags: &[&str],
    script: &str,
    input: Stdio,
) -> (Child, BufReader<LimitedReader<ChildStdout>>) {
    let mut command = user.command(&[&["run"], flags, &[IMAGE, "sh", "-c", script]].concat());
    command.stdin(input);
    let mut kiln = command.stdout(Stdio::piped()).spawn().unwrap();
    let mut output = BufReader::new(LimitedReader::new(kiln.stdout.take().unwrap()));
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert_eq!(line, "READY\n");
    (kiln, output)
}

/// Each process of the script starts others without end, up to the limit of processes.
#[test]
#[ignore = "needs a lab host"]
fn a_guest_with_a_fork_bomb_powers_off() {
    let user = User::new();
    import(&user, &json!({}));
    let script = "echo 500 >/proc/sys/kernel/threads-max || exit 1; sleep 1 & delay=$!; \
        bomb() { while true; do bomb & done; }; bomb </dev/null >/dev/null 2>&1 & \
        wait $delay; echo READY; exit 3";
    let (mut kiln, _output) = start(&user, &["--cpus=2"], script);
    let started = Instant::now();
    assert_eq!(end_of(&mut kiln).unwrap().code(), Some(3));
    // The agent waits for the processes for five seconds at most.
    let time = started.elapsed();
    assert!(time < Duration::from_secs(4), "{time:?}");
    user.expect_no_vms();
}

/// Sends a signal to a command.
fn send(kiln: &Child, signal: Signal) {
    kill(Pid::from_raw(kiln.id().try_into().unwrap()), signal).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_signal_reaches_the_program() {
    let user = User::new();
    import(&user, &json!({}));
    let wait_forever = "echo READY; while true; do busybox usleep 10000; done";
    let script = format!("trap 'echo GOT; exit 9' INT; {wait_forever}");
    let (mut kiln, mut output) = start(&user, &[], &script);
    send(&kiln, Signal::SIGINT);
    let mut rest = String::new();
    output.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "GOT\n");
    assert_eq!(end_of(&mut kiln).unwrap().code(), Some(9));
    user.expect_no_vms();

    // The second signal kills the VM of a program that ignores the first one.
    let script = format!("trap 'echo IGNORED' TERM; {wait_forever}");
    let (mut kiln, mut output) = start(&user, &[], &script);
    send(&kiln, Signal::SIGTERM);
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert_eq!(line, "IGNORED\n");
    send(&kiln, Signal::SIGTERM);
    assert_eq!(end_of(&mut kiln).unwrap().code(), Some(137));
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_second_signal_ends_a_command_whose_input_is_not_read() {
    let user = User::new();
    import(&user, &json!({}));
    let script = "echo READY; while true; do busybox usleep 10000; done";
    let (mut kiln, _output) = start_with_input(&user, &[], script, Stdio::piped());
    let mut input = kiln.stdin.take().unwrap();
    // The write fails when the command ends.
    let writing = thread::spawn(move || while input.write_all(&[b'x'; 1 << 12]).is_ok() {});
    // All buffers on the way to the program become full.
    thread::sleep(Duration::from_secs(1));
    assert!(!writing.is_finished());
    for _ in 0..2 {
        send(&kiln, Signal::SIGTERM);
        // The same signal is received only once if it is still pending.
        thread::sleep(Duration::from_millis(300));
    }
    assert_eq!(end_of(&mut kiln).unwrap().code(), Some(137));
    writing.join().unwrap();
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn the_vm_ends_with_a_killed_command() {
    let user = User::new();
    import(&user, &json!({}));
    let script = "echo READY; while true; do busybox usleep 10000; done";
    let (mut kiln, _output) = start(&user, &["--name=web"], script);
    let process = user.inspect("web")["process"]["id"].clone();
    send(&kiln, Signal::SIGKILL);
    end_of(&mut kiln).unwrap();
    let process = format!("/proc/{process}");
    wait_until("the end of the VM", || {
        !std::path::Path::new(&process).exists()
    });
    user.try_kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
    assert_eq!(vms_with_files(&user), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_program_receives_the_input() {
    let user = User::new();
    import(&user, &json!({}));
    let sent: Vec<u8> = (0..1_u32 << 18).flat_map(u32::to_le_bytes).collect();
    let mut command = user.command(&["run", IMAGE, "cat"]);
    let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut kiln = command.spawn().unwrap();
    let mut input = kiln.stdin.take().unwrap();
    let content = sent.clone();
    let writer = std::thread::spawn(move || input.write_all(&content).unwrap());
    let output = output_of(kiln).unwrap();
    writer.join().unwrap();
    assert!(output.status.success());
    assert!(output.stdout == sent, "{} bytes", output.stdout.len());

    // An input that remains open does not delay the end.
    let mut command = user.command(&["run", IMAGE, "true"]);
    let mut kiln = command.stdin(Stdio::piped()).spawn().unwrap();
    let input = kiln.stdin.take();
    let started = Instant::now();
    assert!(end_of(&mut kiln).unwrap().success());
    assert!(started.elapsed() < Duration::from_secs(8));
    drop(input);
}

#[test]
#[ignore = "needs a lab host"]
fn a_program_can_have_a_terminal() {
    let user = User::new();
    import(&user, &json!({}));
    let script = "busybox tty; test -t 0 && test -t 2 && echo TERMINAL $TERM";
    let mut command = user.command(&["run", "-t", IMAGE, "sh", "-c", script]);
    command.env("TERM", "vt220");
    expect(
        &user,
        &Outcome::of(command),
        0,
        "/dev/pts/0\r\nTERMINAL vt220\r\n",
    );
}
