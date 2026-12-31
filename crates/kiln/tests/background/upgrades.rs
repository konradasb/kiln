//! Tests of the current program with VMs, snapshots and agents of earlier releases.
//!
//! `docs/versions-and-support.md` defines what stays compatible. `cargo xtask test` provides the
//! releases. An architecture without an earlier release has nothing to test.

use std::fs;
use std::path::{Path, PathBuf};

use kiln_lab_files::{earlier_releases, kiln_program, wait_until};

use crate::user::User;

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
fn expect_a_working_agent(user: &User) {
    let elsewhere = ["exec", "-e", "A=b", "-d", "/tmp", "web", "--", "sh", "-c"];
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
    user.kiln(&["cp", &at("site"), "web:/tmp"]);
    user.kiln(&["cp", "web:/tmp/site", &at("back")]);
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

#[test]
#[ignore = "needs a lab host"]
fn a_vm_of_an_earlier_release_stays_manageable() {
    for release in earlier_releases() {
        println!("{}", release.display());
        let mut user = user_of(release.join("kiln"));
        user.program = kiln_program();
        assert_eq!(user.list(), [("web".to_owned(), "running".to_owned())]);
        expect_a_working_agent(&user);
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
        expect_a_working_agent(&user);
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
            expect_a_working_agent(&user);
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
        expect_a_working_agent(&user);
        user.kiln(&["rm", "--force", "web"]);

        user = user_of(kiln_program());
        replace_agent(&user, &release.join("kiln-agent"));
        expect_a_working_agent(&user);
    }
}
