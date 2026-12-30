//! Tests of shared directories.

use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use kiln_lab_files::{run_program, wait_until};

use super::{Foreground, Host};

/// The kernel parameters for a guest with only a shell.
const SHELL: &str = "--extra-arguments=init=/bin/sh rw";

/// The option for a VM whose devices can change.
const HOTPLUG: &str = "--set=lifecycle.hotplug=true";

/// Creates a directory for the guest, and returns its path and the argument for the command line.
fn shared_directory(host: &Host) -> (PathBuf, String) {
    let path = host.directory.join("shared");
    fs::create_dir(&path).unwrap();
    let argument = format!("--share={}", path.display());
    (path, argument)
}

/// Starts a VM with a shell and these arguments, and mounts its first shared directory.
fn start_shell(host: &Host, arguments: &[&str]) -> Foreground {
    let mut vm = Foreground::start(host.run(&[&[SHELL], arguments].concat()));
    vm.wait_for("Run /bin/sh as init process");
    vm.enter("busybox mount -t proc none /proc; busybox mount -t virtiofs share0 /mnt; cd /mnt");
    vm
}

/// Powers off a guest, and checks that the VM ends without messages, and its file servers too.
fn power_off(host: &Host, mut vm: Foreground) {
    vm.enter("busybox poweroff -f");
    let (code, messages) = vm.end();
    assert_eq!((code, messages.as_str()), (Some(0), ""));
    wait_until("the file servers exit", || processes(host).is_empty());
}

/// Returns the processes that execute the program of this test.
fn processes(host: &Host) -> Vec<u32> {
    let program = host.directory.join("kiln");
    let mut find = Command::new("pgrep");
    let found = run_program(find.arg("-f").arg(program)).unwrap();
    let found = String::from_utf8(found.stdout).unwrap();
    found.lines().map(|line| line.parse().unwrap()).collect()
}

/// Returns the names in a directory, in alphabetical order.
fn names(directory: &Path) -> Vec<String> {
    let entries = fs::read_dir(directory).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.collect();
    names.sort();
    names
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_guest_and_the_host_change_the_same_files() {
    let host = Host::new();
    let (shared, argument) = shared_directory(&host);
    fs::write(shared.join("from-host"), "written by the host\n").unwrap();
    let mut vm = start_shell(&host, &[&argument]);
    vm.enter("busybox cat from-host");
    vm.wait_for("written by the host");

    vm.enter("echo one > a; echo two >> a; busybox mv a b; busybox mkdir -p d/e; busybox cp b d/e");
    vm.enter("busybox ln b hard; busybox ln -s d/e/b soft; busybox chmod 750 b; busybox mkfifo f");
    vm.enter("exec 3<b; busybox rm b; echo \"open: $(busybox cat <&3 | busybox tr '\\n' ' ')\"");
    vm.wait_for("open: one two");
    vm.enter("exec 3<&-; echo soft: $(busybox tail -n 1 soft), links: $(busybox stat -c %h hard)");
    vm.wait_for("soft: two, links: 1");
    let expected = ["d", "f", "from-host", "hard", "soft"];
    assert_eq!(names(&shared), expected);
    assert_eq!(fs::read(shared.join("soft")).unwrap(), b"one\ntwo\n");
    let metadata = fs::metadata(shared.join("hard")).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o7777, 0o750);

    // The guest sees a change of the host at the latest after the time in the cache.
    fs::write(shared.join("from-host"), "changed by the host\n").unwrap();
    vm.enter("busybox sleep 2; busybox cat from-host");
    vm.wait_for("changed by the host");

    vm.enter("cd /; busybox umount /mnt; busybox mount -t virtiofs share0 /mnt; cd /mnt");
    vm.enter("busybox rm -r d f hard soft; echo left: $(busybox ls)");
    vm.wait_for("left: from-host");
    vm.enter("cd /; busybox umount /mnt && echo not mounted");
    vm.wait_for("not mounted");
    power_off(&host, vm);
    assert_eq!(names(&shared), ["from-host"]);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_large_file_and_many_small_ones_arrive_unchanged() {
    const SIZE: usize = 64 << 20;
    let host = Host::new();
    let (shared, argument) = shared_directory(&host);
    let content: Vec<_> = (0..SIZE / 8).flat_map(usize::to_ne_bytes).collect();
    fs::write(shared.join("large"), &content).unwrap();
    let mut vm = start_shell(&host, &[&argument, "--cpus=2"]);
    vm.enter("busybox dd if=large of=copy bs=1M conv=fsync; echo 3 > /proc/sys/vm/drop_caches");
    vm.enter("busybox cmp large copy && echo the copy is $(echo equal)");
    vm.wait_for("the copy is equal");
    assert!(fs::read(shared.join("copy")).unwrap() == content);

    let many = "busybox mkdir many; for i in $(busybox seq 2000); do echo $i > many/$i; done";
    vm.enter(many);
    vm.enter("echo 3 > /proc/sys/vm/drop_caches; echo files: $(busybox ls many | busybox wc -l)");
    vm.wait_for("files: 2000");
    vm.enter("echo sum: $(busybox cat many/* | busybox awk '{ s += $1 } END { print s }')");
    vm.wait_for("sum: 2001000");
    assert_eq!(fs::read(shared.join("many/1234")).unwrap(), b"1234\n");
    vm.enter("busybox rm -r many; echo files: $(busybox ls | busybox wc -l)");
    vm.wait_for("files: 2");
    power_off(&host, vm);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn links_do_not_lead_out_of_the_directory() {
    let host = Host::new();
    let secret = host.directory.join("secret");
    fs::write(&secret, "a secret\n").unwrap();
    fs::set_permissions(&secret, Permissions::from_mode(0o644)).unwrap();
    let (shared, argument) = shared_directory(&host);
    symlink(&secret, shared.join("absolute")).unwrap();
    symlink("../secret", shared.join("relative")).unwrap();
    symlink(&*host.directory, shared.join("directory")).unwrap();
    let mut vm = start_shell(&host, &[&argument]);
    // The guest resolves the links in its own file system.
    vm.enter("busybox cat absolute relative directory/secret; busybox ls directory/");
    vm.enter("busybox ln -s ../../secret own; busybox cat own ../secret; busybox chmod 777 own");
    vm.enter("echo wrong > absolute; echo wrong > relative; echo wrong > own");
    vm.enter("busybox ln absolute hard; echo wrong > hard; busybox rm -r directory hard");
    vm.enter("echo own root: $(busybox cat /secret)");
    vm.wait_for("own root: wrong");
    power_off(&host, vm);
    assert_eq!(fs::read(&secret).unwrap(), b"a secret\n");
    let metadata = fs::metadata(&secret).unwrap();
    assert_eq!((metadata.mode() & 0o7777, metadata.nlink()), (0o644, 1));
    assert_eq!(names(&shared), ["absolute", "own", "relative"]);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn names_that_differ_only_in_case_are_one_file() {
    let host = Host::new();
    let (shared, argument) = shared_directory(&host);
    let mut vm = start_shell(&host, &[&argument]);
    vm.enter("echo lower > file; echo upper > FILE; echo content: $(busybox cat file)");
    vm.wait_for("content: upper");
    vm.enter("echo entries: $(busybox ls | busybox wc -l); busybox rm FILE");
    vm.wait_for("entries: 1");
    // The guest has the other name in its cache for up to 1 s.
    vm.enter("busybox sleep 2; busybox test -e file || echo no $(echo file)");
    vm.wait_for("no file");
    power_off(&host, vm);
    assert_eq!(names(&shared), Vec::<String>::new());
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_read_only_directory_stays_unchanged() {
    let host = Host::new();
    let (shared, _) = shared_directory(&host);
    fs::write(shared.join("file"), "content\n").unwrap();
    let argument = format!("--share=path={},read_only=true", shared.display());
    let mut vm = start_shell(&host, &[&argument]);
    vm.enter("busybox cat file; echo wrong > file; busybox rm file; busybox mkdir new");
    vm.wait_for("content");
    vm.enter("busybox touch other || echo it is $(echo refused)");
    vm.wait_for("it is refused");
    power_off(&host, vm);
    assert_eq!(names(&shared), ["file"]);
    assert_eq!(fs::read(shared.join("file")).unwrap(), b"content\n");
}

/// Waits until the guest has written two more rounds.
fn wait_for_rounds(directory: &Path) {
    let round = || {
        let text = fs::read_to_string(directory.join("round")).unwrap_or_default();
        text.trim().parse::<u32>().unwrap_or(0)
    };
    let before = round();
    wait_until("two more rounds", || round() > before + 1);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_running_vm_gets_and_loses_a_shared_directory() {
    /// Mounts the directory as soon as it is there, writes a file in each round, and unmounts the
    /// directory when the host creates a file in it.
    const SCRIPT: &str = "busybox mount -t devtmpfs none /dev; echo READY; i=0; \
         while [ ! -e /mnt/leave ]; do i=$((i + 1)); \
         busybox mount -t virtiofs share0 /mnt 2>/dev/null; echo $i >/mnt/round; \
         busybox usleep 20000; done; busybox umount /mnt; echo LEFT; busybox sleep 1000";
    let host = Host::new();
    let (shared, argument) = shared_directory(&host);
    let script = format!("--extra-arguments=init=/bin/sh rw -- -c \"{SCRIPT}\"");
    let arguments = ["--detach", "--name=web", HOTPLUG, &script];
    let started = run_program(&mut host.run(&arguments)).unwrap();
    assert!(started.status.success(), "{started:?}");
    let has_printed = |text: &str| host.output_of(&["logs", "web"]).contains(text);
    wait_until("the guest boots", || has_printed("\nREADY"));
    let added = host.output_of(&["device", "add", "web", &argument]);
    assert_eq!(added.trim(), "share0");
    wait_for_rounds(&shared);

    // The VM process, the starter and the file server.
    let before = processes(&host);
    assert_eq!(before.len(), 3);

    // The VM has the directory after a restart too, with new processes.
    host.output_of(&["stop", "--timeout=0", "web"]);
    host.output_of(&["start", "web"]);
    wait_for_rounds(&shared);
    wait_until("the previous processes exit", || {
        let running = processes(&host);
        !before.iter().any(|process| running.contains(process))
    });

    fs::write(shared.join("leave"), "").unwrap();
    wait_until("the guest unmounts the directory", || has_printed("\nLEFT"));
    host.output_of(&["device", "rm", "web", "share0", "--timeout=30"]);
    assert_eq!(names(&shared), ["leave", "round"]);
    host.output_of(&["rm", "--force", "web"]);
    wait_until("all processes exit", || processes(&host).is_empty());
}
