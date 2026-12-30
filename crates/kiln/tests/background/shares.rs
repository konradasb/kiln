//! Tests of shared host directories in VMs with confined processes.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use kiln_lab_files::wait_until;

use crate::kill;
use crate::user::User;

/// A guest script that writes a file in each round, and counts the rounds in memory.
pub(crate) const WRITE_ROUNDS: &str = "busybox mount -t virtiofs share0 /mnt; i=0; exec 3>/mnt/open; \
     while true; do i=$((i + 1)); echo $i >/mnt/round; echo $i >&3; echo COUNT $i; \
     busybox usleep 20000; done";

/// Creates a directory for a user, and returns its path and the argument for the command line.
pub(crate) fn directory(user: &User, name: &str) -> (PathBuf, String) {
    let path = user.directory.join(name);
    fs::create_dir(&path).unwrap();
    let text = path.to_str().unwrap().to_owned();
    (path, text)
}

/// Waits until the guest has written two more rounds.
pub(crate) fn wait_for_rounds(directory: &Path) {
    let round = || {
        let text = fs::read_to_string(directory.join("round")).unwrap_or_default();
        text.trim().parse::<u32>().unwrap_or(0)
    };
    let before = round();
    wait_until("two more rounds", || round() > before + 1);
}

#[test]
#[ignore = "needs a lab host"]
fn a_share_works_across_forks_and_snapshots() {
    let user = User::new();
    let (shared, path) = directory(&user, "shared");
    let forkable = "--set=lifecycle.forkable=true";
    let share = format!("--share={path}");
    user.run_script(&["run", "--detach", forkable, &share], "web", WRITE_ROUNDS);
    wait_for_rounds(&shared);

    // The child continues to write, independently of its parent.
    assert_eq!(user.kiln(&["fork", "web"]), "web-1\n");
    kill(&user.inspect("web")["process"]["id"]);
    wait_for_rounds(&shared);
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web-1", snapshot]);
    wait_for_rounds(&shared);
    user.kiln(&["rm", "--force", "web-1"]);

    // The open file of the guest is resolved in a copy of the directory.
    let (copied, path) = directory(&user, "copied");
    fs::write(copied.join("open"), "").unwrap();
    let share = format!("--share=share0={path}");
    user.kiln(&["snapshot", "restore", snapshot, &share]);
    wait_until("a write to the open file", || {
        fs::metadata(copied.join("open")).unwrap().size() > 0
    });
    let nowhere = "--share=share0=/nowhere";
    let other = "--name=other";
    let arguments = ["snapshot", "restore", snapshot, other, nowhere];
    user.expect_failure(&arguments, 1, "KILN-E0418");
}

/// The control thread of such a VM has the narrowest system call filter.
#[test]
#[ignore = "needs a lab host"]
fn a_vm_without_forks_and_hotplug_survives_a_snapshot_with_a_share() {
    let user = User::new();
    let (shared, path) = directory(&user, "shared");
    let share = format!("--share={path}");
    user.run_script(&["run", "--detach", &share], "web", WRITE_ROUNDS);
    wait_for_rounds(&shared);
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web", snapshot]);
    wait_for_rounds(&shared);
    user.kiln(&["rm", "--force", "web"]);
    user.kiln(&["snapshot", "restore", snapshot]);
    wait_for_rounds(&shared);
}

#[test]
#[ignore = "needs a lab host"]
fn an_unprivileged_user_can_share_a_directory() {
    let user = User::unprivileged();
    let made = user.directory.join("shared");
    let mut command = Command::new("install");
    let owner = fs::metadata(&user.directory).unwrap();
    let ids = [owner.uid(), owner.gid()].map(|id| id.to_string());
    let command = command.args(["-d", "-o", &ids[0], "-g", &ids[1]]);
    assert!(command.arg(&made).status().unwrap().success());
    let share = format!("--share={}", made.display());
    user.run_script(&["run", "--detach", &share], "web", WRITE_ROUNDS);
    wait_for_rounds(&made);
    let metadata = fs::metadata(made.join("round")).unwrap();
    assert_eq!(metadata.uid(), owner.uid());
}
