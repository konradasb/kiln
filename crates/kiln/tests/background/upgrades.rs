//! Tests of the current program with VMs, snapshots and agents of earlier releases.
//!
//! `docs/versions-and-support.md` defines what stays compatible. `cargo xtask test` provides the
//! releases. An architecture without an earlier release has nothing to test.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use kiln_lab_files::{earlier_releases, kiln_program, wait_until};

use crate::user::{FORKABLE, Storage, User};

/// A guest script that counts continuously, and also runs the agent.
const COUNT_WITH_AGENT: &str = "busybox mount -t devtmpfs none /dev; \
    busybox mount -t proc none /proc; busybox mount -t tmpfs none /tmp; kiln-agent & \
    i=0; while true; do echo COUNT $i; i=$((i + 1)); busybox usleep 20000; done";

/// Returns a user of this program, with a running VM named `web`.
fn user_of(program: PathBuf) -> User {
    let user = User::with_program(program);
    user.run_script(
        &["run", "--detach", "--vsock=cid=5"],
        "web",
        COUNT_WITH_AGENT,
    );
    user.wait_for_output("web", "COUNT 3\r\n");
    user
}

/// Waits until the guest has continued to count.
fn wait_until_it_counts(user: &User) {
    let before = user.kiln(&["logs", "web"]);
    wait_until("more output", || {
        user.kiln(&["logs", "web"]).len() > before.len() + 100
    });
}

/// Runs commands and copies files, in both directions.
fn expect_a_working_agent(user: &User, vm: &str) {
    let elsewhere = ["exec", "-e", "A=b", "-d", "/tmp", vm, "--", "sh", "-c"];
    let elsewhere = [&elsewhere[..], &["echo $A $PWD; exit 3"]].concat();
    let outcome = user.try_kiln(&elsewhere);
    assert_eq!(
        (outcome.code, &*outcome.output),
        (Some(3), "b /tmp\n"),
        "{outcome:?}"
    );
    let at = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    fs::create_dir_all(at("site/pages")).unwrap();
    fs::write(at("site/pages/index"), "hello\n").unwrap();
    user.kiln(&["cp", &at("site"), &format!("{vm}:/tmp")]);
    user.kiln(&["cp", &format!("{vm}:/tmp/site"), &at("back")]);
    assert_eq!(
        fs::read_to_string(at("back/pages/index")).unwrap(),
        "hello\n"
    );
    for copy in ["site", "back"] {
        fs::remove_dir_all(at(copy)).unwrap();
    }
}

/// Replaces the agent of the guest, and waits until the new one answers.
fn replace_agent(user: &User, agent: &Path) {
    user.kiln(&["cp", agent.to_str().unwrap(), "web:/tmp/agent"]);
    // The command ends before the agent that runs it. The new agent exits if the old one still has
    // the port.
    let replace = "busybox setsid sh -c 'busybox sleep 0.3; busybox killall kiln-agent; \
        while busybox killall -0 kiln-agent; do busybox usleep 1000; done; \
        exec /tmp/agent' >/dev/null 2>&1 &";
    user.kiln(&["exec", "web", "--", "sh", "-c", replace]);
    let path = ["exec", "web", "--", "sh", "-c"];
    let path = [&path[..], &["busybox readlink /proc/$PPID/exe"]].concat();
    wait_until("the other agent", || {
        user.try_kiln(&path).output == "/tmp/agent\n"
    });
}

/// The files of a VM whose guest writes to a disk.
struct WrittenDisk {
    storage: Storage,
}

impl WrittenDisk {
    fn new() -> Self {
        let storage = Storage::new("upgrades");
        let image = File::create(storage.at("image")).unwrap();
        image.set_len(16 << 20).unwrap();
        Self { storage }
    }

    /// Starts the VM `web` with all features that later operations need.
    fn start_vm(&self, user: &User) {
        let (image, overlay) = (self.storage.at("image"), self.storage.at("overlay"));
        let disk = format!("--disk=id=data,path={image},overlay={overlay}");
        let track_changes = "--set=memory.track_changes=true";
        let how = ["run", "--detach", "--vsock=cid=5", FORKABLE, track_changes];
        user.run_script_with(&how, "web", COUNT_WITH_AGENT, &[&disk]);
        user.wait_for_output("web", "COUNT 3\r\n");
    }

    /// Lets the guest write a value to a sector of the disk.
    fn write(user: &User, vm: &str, sector: u32, value: &str) {
        let script = format!(
            "echo {value} | busybox dd of=/dev/vdb bs=512 seek={sector} conv=sync,fsync 2>/dev/null"
        );
        user.kiln(&["exec", vm, "--", "sh", "-c", &script]);
    }

    /// Checks the value that the guest reads from the disk, and not from its page cache.
    fn expect(user: &User, vm: &str, sector: u32, value: &str) {
        let script = format!(
            "echo 3 > /proc/sys/vm/drop_caches; \
             busybox dd if=/dev/vdb bs=512 skip={sector} count=1 2>/dev/null | busybox tr -d '\\0'"
        );
        let read = user.kiln(&["exec", vm, "--", "sh", "-c", &script]);
        assert_eq!(read.trim_end(), value);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_of_an_earlier_release_stays_manageable() {
    for release in earlier_releases() {
        println!("{}", release.display());
        let mut user = user_of(release.join("kiln"));
        user.program = kiln_program();
        assert_eq!(user.list(), [("web".to_owned(), "running".to_owned())]);
        expect_a_working_agent(&user, "web");
        user.kiln(&["pause", "web"]);
        assert_eq!(user.inspect("web")["state"], "paused");
        user.kiln(&["resume", "web"]);
        wait_until_it_counts(&user);
        user.kiln(&["stop", "--force", "web"]);
        let events = user.kiln(&["events", "web"]);
        assert!(events.contains("stopped"), "{events}");
        // The new process has the current version.
        user.kiln(&["start", "web"]);
        user.wait_for_output("web", "COUNT 3\r\n");
        expect_a_working_agent(&user, "web");
        user.kiln(&["rm", "--force", "web"]);
        user.expect_no_vms();
    }
}

/// Checks the statements about downgrades in `docs/operations.md`.
#[test]
#[ignore = "needs a lab host"]
fn an_earlier_release_manages_a_vm_of_this_one() {
    let stopped = [("web".to_owned(), "stopped".to_owned())];
    for release in earlier_releases() {
        println!("{}", release.display());
        let mut user = user_of(kiln_program());
        user.program = release.join("kiln");
        assert_eq!(user.list(), [("web".to_owned(), "running".to_owned())]);
        expect_a_working_agent(&user, "web");
        user.kiln(&["stop", "--force", "web"]);
        // The new process has the earlier version.
        user.kiln(&["start", "web"]);
        user.wait_for_output("web", "COUNT 3\r\n");
        expect_a_working_agent(&user, "web");
        user.kiln(&["rm", "--force", "web"]);
        assert_eq!(user.list(), []);

        // Kiln 1.0 does not know the record on the disk.
        user.program = kiln_program();
        assert_eq!(user.list(), stopped);
        user.kiln(&["rm", "web"]);
        user.expect_no_vms();

        let mut user = user_of(kiln_program());
        user.restart_host();
        user.program = release.join("kiln");
        assert_eq!(user.list(), []);
        user.program = kiln_program();
        assert_eq!(user.list(), stopped);
        user.kiln(&["start", "web"]);
        user.wait_for_output("web", "COUNT 3\r\n");
        user.kiln(&["rm", "--force", "web"]);
        user.expect_no_vms();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_of_an_earlier_release_is_restored() {
    for release in earlier_releases() {
        println!("{}", release.display());
        let mut user = user_of(release.join("kiln"));
        let at = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
        let (before, after) = (at("before"), at("after"));
        user.kiln(&["snapshot", "create", "web", &before]);
        user.program = kiln_program();
        // The process of the VM still has the earlier version.
        user.kiln(&["snapshot", "create", "web", &after]);
        user.kiln(&["rm", "--force", "web"]);
        for snapshot in [&before, &after] {
            user.kiln(&["snapshot", "restore", snapshot]);
            wait_until_it_counts(&user);
            expect_a_working_agent(&user, "web");
            user.kiln(&["rm", "--force", "web"]);
        }
        user.expect_no_vms();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn programs_and_agents_of_different_releases_work_together() {
    for release in earlier_releases() {
        println!("{}", release.display());
        // The root filesystem contains the current agent.
        let mut user = user_of(release.join("kiln"));
        expect_a_working_agent(&user, "web");
        user.kiln(&["rm", "--force", "web"]);

        user = user_of(kiln_program());
        replace_agent(&user, &release.join("kiln-agent"));
        expect_a_working_agent(&user, "web");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_vm_moves_from_an_earlier_release() {
    for release in earlier_releases() {
        println!("{}", release.display());
        let disk = WrittenDisk::new();
        let mut user = User::with_program(release.join("kiln"));
        disk.start_vm(&user);
        WrittenDisk::write(&user, "web", 8, "before");
        user.program = kiln_program();
        user.kiln(&["serve", "--detach", "--name=moved"]);
        assert_eq!(user.kiln(&["migrate", "web", "moved"]), "moved\n");
        wait_until("a guest that continues", || {
            user.list() == [("moved".to_owned(), "running".to_owned())]
        });
        WrittenDisk::expect(&user, "moved", 8, "before");
        expect_a_working_agent(&user, "moved");

        // The VM has the abilities of the current version, and its disk keeps the format.
        WrittenDisk::write(&user, "moved", 9, "after");
        let children = format!("--temporary-overlays={}", disk.storage.path());
        let child = user.kiln(&["fork", &children, "moved"]);
        for vm in ["moved", child.trim_end()] {
            WrittenDisk::expect(&user, vm, 8, "before");
            WrittenDisk::expect(&user, vm, 9, "after");
        }
        user.kiln(&["rm", "--force", child.trim_end()]);
        user.kiln(&["stop", "--force", "moved"]);
        user.kiln(&["start", "moved"]);
        user.wait_for_output("moved", "COUNT 3\r\n");
        WrittenDisk::expect(&user, "moved", 9, "after");
        user.kiln(&["rm", "--force", "moved"]);
        user.expect_no_vms();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn incremental_snapshots_continue_across_releases() {
    for release in earlier_releases() {
        println!("{}", release.display());
        let disk = WrittenDisk::new();
        let mut user = User::with_program(release.join("kiln"));
        disk.start_vm(&user);
        let at = |name: &str| disk.storage.at(name);
        let (full, second, third) = (at("full"), at("second"), at("third"));
        WrittenDisk::write(&user, "web", 8, "full");
        user.kiln(&["snapshot", "create", "--with-disks", "web", &full]);
        WrittenDisk::write(&user, "web", 9, "second");
        // The process of the VM still has the earlier version.
        user.program = kiln_program();
        let parent = ["snapshot", "create", "--with-disks", "--parent"];
        user.kiln(&[&parent[..], &[&full, "web", &second]].concat());
        user.kiln(&["rm", "--force", "web"]);

        let restore = |snapshot: &str, parents: &[&str], overlay: &str| {
            let overlay = format!("--disk=data=overlay={}", at(overlay));
            let parents = parents.iter().flat_map(|parent| ["--parent", parent]);
            let mut command = vec!["snapshot", "restore"];
            command.extend(parents);
            command.extend([&*overlay, snapshot]);
            user.kiln(&command);
            wait_until_it_counts(&user);
        };
        restore(&second, &[&full], "restored");
        WrittenDisk::expect(&user, "web", 8, "full");
        WrittenDisk::expect(&user, "web", 9, "second");
        WrittenDisk::write(&user, "web", 10, "third");
        user.kiln(&[&parent[..], &[&second, "web", &third]].concat());
        user.kiln(&["rm", "--force", "web"]);

        restore(&third, &[&full, &second], "restored-again");
        for (sector, value) in [(8, "full"), (9, "second"), (10, "third")] {
            WrittenDisk::expect(&user, "web", sector, value);
        }
        user.kiln(&["rm", "--force", "web"]);
        user.expect_no_vms();
    }
}
