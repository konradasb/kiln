//! Commands on a host without free storage, memory or process IDs.
//!
//! Each shortage affects only the test: a small file system in memory that no other process sees,
//! or a control group of its own.

use std::env::{current_exe, temp_dir, var_os};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::time::Duration;
use std::{fs, thread};

use kiln_lab_files::wait_until;
use kiln_test_files::TestDirectory;

use crate::user::{COUNT, FORKABLE, Outcome, User};

/// The environment variable that marks the process with its own file system.
const MARK: &str = "KILN_TEST_HAS_OWN_STORAGE";

/// The size of this file system, which has no space for a snapshot of the guest.
const SIZE: usize = 32 << 20;

/// A control group that is removed on drop, after the end of its processes.
struct ControlGroup(PathBuf);

impl ControlGroup {
    fn new(name: &str) -> Self {
        let name = format!("kiln-{name}-{}", process::id());
        let path = Path::new("/sys/fs/cgroup").join(name);
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn set(&self, file: &str, value: &str) {
        fs::write(self.0.join(file), value).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.0.join(file)).unwrap()
    }

    /// Runs a command in the group. The process of a new VM also belongs to it.
    fn run(&self, command: &Command) -> Outcome {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", "echo $$ >\"$0\" && exec \"$@\""]);
        shell.arg(self.0.join("cgroup.procs"));
        shell.arg(command.get_program()).args(command.get_args());
        shell.envs(
            command
                .get_envs()
                .filter_map(|(name, value)| Some((name, value?))),
        );
        Outcome::of(shell)
    }
}

impl Drop for ControlGroup {
    fn drop(&mut self) {
        // The kernel removes a process from its group soon after its end.
        let is_removed = (0..500).any(|_| {
            thread::sleep(Duration::from_millis(10));
            fs::remove_dir(&self.0).is_ok()
        });
        // After a failed test, a second panic would hide the first one.
        assert!(is_removed || thread::panicking(), "the group is not empty");
    }
}

/// Runs the calling test again, in a process whose temporary directory is a small file system that
/// ends with it. Returns false in this process, where the caller has to continue.
fn has_run_with_own_storage() -> bool {
    if var_os(MARK).is_some() {
        return false;
    }
    let directory = TestDirectory::new("full");
    let mount = format!("mount -t tmpfs -o size={SIZE} none \"$TMPDIR\" && exec \"$0\" \"$@\"");
    let mut command = Command::new("unshare");
    command.args(["--mount", "/bin/sh", "-c", &mount]);
    command.arg(current_exe().unwrap());
    command.args([
        thread::current().name().unwrap(),
        "--exact",
        "--include-ignored",
    ]);
    command.env(MARK, "").env("TMPDIR", &*directory);
    let Outcome {
        code,
        output,
        error,
    } = Outcome::of(command);
    let has_passed = code == Some(0) && output.contains("1 passed");
    assert!(has_passed, "{output}{error}");
    true
}

/// Writes to a file until the file system is full.
fn fill(filler: &Path) {
    let error = fs::write(filler, vec![1; SIZE + 1]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StorageFull);
}

/// Checks that a command has failed because of the shortage.
fn expect_shortage(outcome: &Outcome, error: &str) {
    assert_ne!(outcome.code, Some(0), "{outcome:?}");
    assert!(outcome.error.contains("error: "), "{outcome:?}");
    assert!(outcome.error.contains(error), "{outcome:?}");
}

/// Checks that the guest runs. The console log does not show this on a full disk.
fn expect_progress(user: &User) {
    assert_eq!(user.inspect("web")["state"], "running");
    let exits = || -> Vec<String> {
        let metrics = user.kiln(&["metrics", "web"]);
        let lines = metrics.lines().filter(|line| line.starts_with("kiln_vcpu"));
        lines.map(str::to_owned).collect()
    };
    let before = exits();
    assert_ne!(before.len(), 0);
    wait_until("progress of the guest", || exits() != before);
}

#[test]
#[ignore = "needs a lab host"]
fn a_full_disk_affects_only_commands_that_write() {
    const SHORTAGE: &str = "No space left on device";

    if has_run_with_own_storage() {
        return;
    }
    let user = User::new();
    let filler = temp_dir().join("filler");
    user.run_script(&["run", "--detach", FORKABLE], "web", COUNT);
    user.wait_for_output("web", "COUNT 3\r\n");

    fill(&filler);
    let other = user.script_command(&["run", "--detach"], "other", COUNT, &[]);
    expect_shortage(&Outcome::of(other), SHORTAGE);
    expect_shortage(&user.try_kiln(&["fork", "web"]), SHORTAGE);
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    let saved = user.try_kiln(&["snapshot", "create", "web", snapshot]);
    expect_shortage(&saved, SHORTAGE);
    assert!(!fs::exists(snapshot).unwrap());
    assert_eq!(user.list(), [("web".to_owned(), "running".to_owned())]);
    expect_progress(&user);

    // The failures have no later consequences.
    fs::remove_file(&filler).unwrap();
    assert_eq!(user.kiln(&["fork", "web"]), "web-1\n");
    user.kiln(&["rm", "--force", "web-1"]);

    fill(&filler);
    user.kiln(&["stop", "--force", "web"]);
    // The start needs no space if the host has some left in the blocks of the files.
    let started = user.try_kiln(&["start", "web"]);
    if started.code != Some(0) {
        expect_shortage(&started, SHORTAGE);
    }
    fs::remove_file(&filler).unwrap();
    if started.code != Some(0) {
        user.kiln(&["start", "web"]);
    }
    expect_progress(&user);
    fill(&filler);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

/// The kernel kills the process of a VM whose control group is too small for the guest.
#[test]
#[ignore = "needs a lab host"]
fn a_vm_without_memory_can_start_again() {
    const USE_MEMORY: &str = "busybox mount -t tmpfs -o size=100M none /tmp; \
        busybox dd if=/dev/urandom of=/tmp/file bs=1M count=90 2>/dev/null; echo FILLED; \
        busybox sleep 1000";

    // The user is dropped first, and with it the processes in the group.
    let group = ControlGroup::new("memory");
    group.set("memory.max", "96M");
    group.set("memory.swap.max", "0");
    let user = User::new();
    user.run_script(&["run", "--detach"], "other", COUNT);
    let run = user.script_command(&["run", "--detach"], "web", USE_MEMORY, &[]);
    let outcome = group.run(&run);
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
    let vm = user.wait_for_state("web", "stopped");
    assert_eq!(vm["stop"]["problem"]["code"], "KILN-E0306");
    let events = group.read("memory.events");
    assert!(!events.contains("oom_kill 0\n"), "{events}");

    user.kiln(&["metrics"]);
    assert_eq!(user.inspect("other")["state"], "running");
    // This process is not in the group.
    user.kiln(&["start", "web"]);
    user.wait_for_line("web", "FILLED");
    user.kiln(&["rm", "--force", "web", "other"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_survives_the_lack_of_process_ids() {
    const SHORTAGE: &str = "Resource temporarily unavailable";

    // The user is dropped first, and with it the processes in the group.
    let group = ControlGroup::new("processes");
    let user = User::new();
    let run = user.script_command(&["run", "--detach", FORKABLE], "web", COUNT, &[]);
    // The number includes the command, the process of the VM and their threads.
    for limit in ["1", "2", "3", "4"] {
        group.set("pids.max", limit);
        expect_shortage(&group.run(&run), SHORTAGE);
        user.expect_no_vms();
    }
    group.set("pids.max", "max");
    let outcome = group.run(&run);
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
    user.wait_for_output("web", "COUNT 3\r\n");

    group.set("pids.max", group.read("pids.current").trim_end());
    expect_shortage(&user.try_kiln(&["fork", "web"]), SHORTAGE);
    expect_progress(&user);
    // These operations use the existing threads.
    let snapshot = user.directory.join("snapshot");
    user.kiln(&["snapshot", "create", "web", snapshot.to_str().unwrap()]);
    expect_progress(&user);

    group.set("pids.max", "max");
    assert_eq!(user.kiln(&["fork", "web"]), "web-1\n");
    group.set("pids.max", "0");
    user.kiln(&["stop", "--force", "web", "web-1"]);
    user.kiln(&["rm", "web", "web-1"]);
    user.expect_no_vms();
}
