//! Tests of snapshots and restore through the command line.

use std::fs::{self, File, OpenOptions};
use std::process::Command;

use kiln_lab_files::{kiln_program, wait_until};

use serde_json::{Value, json};

use crate::kill;
use crate::user::{COUNT, Outcome, User};

#[test]
#[ignore = "needs a lab host"]
fn a_restored_vm_continues_from_the_snapshot() {
    let user = User::new();
    user.run_script(&["create"], "web", COUNT);
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let (snapshot, other) = (path("snapshot"), path("other"));
    user.expect_failure(&["snapshot", "create", "web", &snapshot], 5, "KILN-E0301");
    assert!(!fs::exists(&snapshot).unwrap());
    user.kiln(&["start", "web"]);
    user.wait_for_output("web", "COUNT 20\r\n");
    let id = user.kiln(&["snapshot", "create", "web", &snapshot]);
    assert_eq!(id.trim().len(), 32, "{id}");
    assert_eq!(user.inspect("web")["state"], "running");
    user.expect_failure(&["snapshot", "create", "web", &snapshot], 1, "KILN-E0503");
    // A paused VM remains paused.
    user.kiln(&["pause", "web"]);
    user.kiln(&["snapshot", "create", "web", &other]);
    assert_eq!(user.inspect("web")["state"], "paused");
    let inspected = user.kiln(&["snapshot", "inspect", &snapshot]);
    let inspected: Value = serde_json::from_str(&inspected).unwrap();
    assert_eq!(inspected["id"], id.trim());
    assert_eq!(inspected["memory_size"], "128MiB");
    assert_eq!(inspected["spec"]["name"], "web");

    // The name of a VM is unique.
    user.expect_failure(&["snapshot", "restore", &snapshot], 5, "web");
    user.kiln(&["rm", "--force", "web"]);
    let restored = user.kiln(&["snapshot", "restore", &snapshot]);
    assert_eq!(restored, "web\n");
    wait_until_it_counts(&user, "web");
    user.kiln(&["rm", "--force", "web"]);

    user.kiln(&["snapshot", "restore", "--paused", &snapshot]);
    assert_eq!(user.inspect("web")["state"], "paused");
    user.kiln(&["resume", "web"]);
    // A recorded working set accelerates later restores.
    wait_until_it_counts(&user, "web");
    user.expect_failure(&["snapshot", "record", "web", &other], 1, "KILN-E0514");
    assert!(!fs::exists(format!("{other}/working-set.unfinished")).unwrap());
    let recorded = user.kiln(&["snapshot", "record", "web", &snapshot]);
    assert!(recorded.ends_with(" written\n"), "{recorded}");
    user.kiln(&["rm", "--force", "web"]);
    user.kiln(&["snapshot", "restore", &snapshot]);
    wait_until_it_counts(&user, "web");
    user.expect_failure(&["snapshot", "record", "web", &snapshot], 1, "KILN-E0514");
    assert!(fs::exists(format!("{snapshot}/working-set")).unwrap());
    // The restored VM is a normal VM, and boots after a new start.
    user.kiln(&["stop", "--force", "web"]);
    user.kiln(&["start", "web"]);
    user.wait_for_output("web", "COUNT 1\r\n");
    user.kiln(&["rm", "--force", "web"]);
    user.expect_failure(&["snapshot", "restore", &path("none")], 1, "KILN-E0505");
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn an_unprivileged_user_can_record_a_working_set() {
    // The recording uses a userfaultfd, which the lab host permits only to root for all accesses.
    let user = User::unprivileged();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 20\r\n");
    let snapshot = user.directory.join("snapshot").to_str().unwrap().to_owned();
    user.kiln(&["snapshot", "create", "web", &snapshot]);
    user.kiln(&["rm", "--force", "web"]);

    user.kiln(&["snapshot", "restore", &snapshot]);
    wait_until_it_counts(&user, "web");
    let recorded = user.kiln(&["snapshot", "record", "web", &snapshot]);
    assert!(recorded.ends_with(" written\n"), "{recorded}");
    assert!(fs::exists(format!("{snapshot}/working-set")).unwrap());
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_moves_through_a_pipe() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 20\r\n");
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let (stream, received) = (path("stream"), path("received"));

    // The shell connects the commands with a pipe.
    let kiln = kiln_program();
    let shell = |script: &str| {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]).env("KILN", &kiln);
        user.select_directories(&mut command);
        Outcome::of(command)
    };
    let copied = shell(&format!(
        "$KILN snapshot create web - | tee {stream} | $KILN snapshot receive {received}"
    ));
    assert_eq!(copied.code, Some(0), "{copied:?}");
    let id = copied.output.trim();
    assert_eq!(copied.error.trim(), id);
    for snapshot in [&stream, &received] {
        let inspected = user.kiln(&["snapshot", "inspect", snapshot]);
        let inspected: Value = serde_json::from_str(&inspected).unwrap();
        assert_eq!(inspected["id"], id);
    }
    assert_eq!(user.inspect("web")["state"], "running");
    user.expect_failure(&["snapshot", "restore", &stream], 5, "web");
    user.kiln(&["rm", "--force", "web"]);

    // Restore from the file, from the directory, and from standard input.
    for snapshot in [&stream, &received] {
        assert_eq!(user.kiln(&["snapshot", "restore", snapshot]), "web\n");
        wait_until_it_counts(&user, "web");
        user.kiln(&["rm", "--force", "web"]);
    }
    // Standard input is a pipe, or a file that also contains other data before the stream.
    let inputs = [
        format!("cat {stream} | $KILN snapshot restore -"),
        format!(
            "(echo other; cat {stream}) > {stream}.later; \
             (read line; $KILN snapshot restore -) < {stream}.later"
        ),
    ];
    for input in inputs {
        let restored = shell(&input);
        assert_eq!(restored.output, "web\n", "{restored:?}");
        wait_until_it_counts(&user, "web");
        user.kiln(&["rm", "--force", "web"]);
    }
    let restored = shell(&format!("$KILN snapshot restore - < {stream}"));
    assert_eq!(restored.output, "web\n", "{restored:?}");
    wait_until_it_counts(&user, "web");
    user.kiln(&["rm", "--force", "web"]);
    // The shell can also open the directory.
    let restored = shell(&format!(
        "$KILN snapshot restore --parent /dev/fd/5 /dev/fd/4 4<{received} 5<{received}"
    ));
    assert_eq!(restored.output, "web\n", "{restored:?}");
    wait_until_it_counts(&user, "web");
    // A truncated stream causes an error, and leaves no VM and no directory.
    let half = fs::metadata(&stream).unwrap().len() / 2;
    let cut = |command: &str| {
        shell(&format!(
            "head -c {half} {stream} | $KILN snapshot {command}"
        ))
    };
    user.kiln(&["rm", "--force", "web"]);
    let other = path("other");
    for command in ["restore -".to_owned(), format!("receive {other}")] {
        let outcome = cut(&command);
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(outcome.error.contains("KILN-E0506"), "{outcome:?}");
    }
    assert!(!fs::exists(&other).unwrap());
    user.expect_no_vms();
}

/// Waits until the restored guest has continued to count.
pub(crate) fn wait_until_it_counts(user: &User, name: &str) {
    wait_until("it counts", || {
        user.kiln(&["logs", name]).matches("COUNT").count() > 10
    });
    let logs = user.kiln(&["logs", name]);
    assert!(!logs.contains("COUNT 1\r\n"), "it did not boot: {logs}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_large_snapshot_reports_its_progress() {
    let user = User::new();
    let script = "busybox mount -t tmpfs -o size=400M tmpfs /tmp; \
        busybox dd if=/dev/urandom of=/tmp/file bs=1M count=300 2>/dev/null; \
        echo FULL; busybox sleep 1000";
    let how = ["run", "--detach"];
    user.run_script_with(&how, "web", script, &["--set=memory.size=512MiB"]);
    user.wait_for_output("web", "FULL\r\n");
    // The speed of the disk varies between hosts, so the reader of a stream sets the duration. It
    // pauses for longer than 100 ms, which is the interval of the reports.
    let reader = "(head -c 200000000; sleep 1; cat) > /dev/null";
    let mut command = Command::new("/bin/sh");
    command.args(["-c", &format!("$KILN snapshot create web - | {reader}")]);
    command.env("KILN", kiln_program());
    user.select_directories(&mut command);
    let created = Outcome::of(command);
    assert_eq!(created.code, Some(0), "{created:?}");
    let id = created.error;
    user.kiln(&["stop", "--force", "web"]);

    let events = user.kiln(&["events", "--output=json", "web"]);
    let events = events.lines().map(serde_json::from_str::<Value>);
    let progress: Vec<_> = events
        .map(Result::unwrap)
        .filter(|event| event["type"] == "snapshot-progress")
        .collect();
    assert!(progress.len() <= 10, "{progress:?}");
    assert!(!progress.is_empty(), "no progress");
    assert!(progress.iter().all(|event| event["snapshot"] == id.trim()));
    let said = user.kiln(&["events", "web"]);
    assert!(said.contains("% of the snapshot is written\n"), "{said}");
    user.kiln(&["rm", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn several_vms_can_be_restored_from_one_snapshot() {
    let user = User::new();
    user.run_script(&["run", "--detach", "--vsock=cid=5"], "web", COUNT);
    user.wait_for_output("web", "COUNT 20\r\n");
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let snapshot = path("snapshot");
    user.kiln(&["snapshot", "create", "web", &snapshot]);

    // Each VM has its own name, socket and output, while the first VM continues to run.
    let restore =
        |flags: &[&str]| user.try_kiln(&[&["snapshot", "restore"], flags, &[&snapshot]].concat());
    let second = restore(&["--name=second", "--serial=terminal"]);
    assert_eq!(
        (second.code, &*second.output),
        (Some(0), "second\n"),
        "{second:?}"
    );
    let file = path("third.log");
    let serial = format!("--serial=output=file,path={file}");
    let third = restore(&[
        "--name=third",
        "--clock=continue",
        &serial,
        "--vsock",
        &path("third.vsock"),
    ]);
    assert_eq!(
        (third.code, &*third.output),
        (Some(0), "third\n"),
        "{third:?}"
    );
    for name in ["second", "third"] {
        wait_until_it_counts(&user, name);
        assert_eq!(user.inspect(name)["state"], "running");
    }
    assert_eq!(user.inspect("web")["state"], "running");
    let spec = user.inspect("second")["spec"].take();
    // The runtime directory is in tmpfs, so the size of the log is limited.
    assert_eq!(spec["serial"]["keep"], "4MiB", "{spec}");
    assert_eq!(spec["vsock"]["socket"], path("kiln/second/vsock.sock"));
    let spec = user.inspect("third")["spec"].take();
    assert_eq!(spec["vsock"]["socket"], path("third.vsock"));
    assert!(fs::read_to_string(&file).unwrap().contains("COUNT"));

    for (flag, error) in [
        ("--disk=disk7=/dev/null", "disks.disk7"),
        ("--set=memory.size=1GiB", "memory"),
        ("--set=lifecycle.on_stop=exit", "KILN-E0205"),
        ("--disk=disk0=/none", "/none"),
    ] {
        let refused = restore(&["--name=fourth", flag]);
        assert_ne!(refused.code, Some(0), "{refused:?}");
        assert!(refused.error.contains(error), "{refused:?}");
    }
    for name in ["web", "second", "third"] {
        user.kiln(&["rm", "--force", name]);
    }
    user.expect_no_vms();
}

/// Otherwise, a paused VM would remain, although the command has failed.
#[test]
#[ignore = "needs a lab host"]
fn a_restored_vm_that_cannot_run_is_removed() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 20\r\n");
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web", snapshot]);
    // The deadline counts from the creation of the VM. The request to resume usually comes later.
    let late = r#"--set=lifecycle.deadline={"after_ms":1,"action":"pause"}"#;
    let restore = ["snapshot", "restore", "--name=late", late, snapshot];
    let outcome = user.try_kiln(&restore);
    if outcome.code == Some(0) {
        println!("this host is too fast: the guest has resumed within the deadline");
        user.kiln(&["rm", "--force", "late"]);
    } else {
        assert_eq!(outcome.code, Some(5), "{outcome:?}");
        assert!(outcome.error.contains("KILN-E0316"), "{outcome:?}");
    }
    assert_eq!(user.list(), [("web".to_owned(), "running".to_owned())]);
    // The name is free, and a paused VM remains if the user requests it.
    let paused = [&restore[..2], &["--paused"], &restore[2..]].concat();
    user.kiln(&paused);
    assert_eq!(user.inspect("late")["state"], "paused");
    user.kiln(&["rm", "--force", "web", "late"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_chain_of_incremental_snapshots_can_be_restored() {
    let user = User::new();
    let tracked = ["run", "--detach", "--set=memory.track_changes=true"];
    user.run_script(&tracked, "web", COUNT);
    user.wait_for_output("web", "COUNT 20\r\n");
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let [full, first, second, other] = ["full", "first", "second", "other"].map(path);
    // No snapshot exists yet, so an incremental snapshot is not possible.
    user.kiln(&["snapshot", "create", "web", &other]);
    let id = user.kiln(&["snapshot", "create", "web", &full]);
    let refused = ["snapshot", "create", "--parent", &other, "web", &first];
    user.expect_failure(&refused, 1, "KILN-E0509");
    assert!(!fs::exists(&first).unwrap());
    user.kiln(&["snapshot", "create", "--parent", &full, "web", &first]);
    user.wait_for_output("web", "COUNT 40\r\n");
    user.kiln(&["snapshot", "create", "--parent", &first, "web", &second]);
    let inspected: Value =
        serde_json::from_str(&user.kiln(&["snapshot", "inspect", &first])).unwrap();
    assert_eq!(inspected["parent"], id.trim());
    user.kiln(&["rm", "--force", "web"]);

    user.expect_failure(&["snapshot", "restore", &second], 1, "KILN-E0510");
    let parents = ["--parent", &full, "--parent", &first];
    user.kiln(&[&["snapshot", "restore"], &parents[..], &[&second]].concat());
    wait_until_it_counts(&user, "web");
    // Dirty page tracking remains active, so the next snapshot can use the restored snapshot as its
    // base.
    let third = path("third");
    user.kiln(&["snapshot", "create", "--parent", &second, "web", &third]);
    user.kiln(&["rm", "--force", "web"]);
    let parents = [&parents[..], &["--parent", &second]].concat();
    user.kiln(
        &[
            &["snapshot", "restore", "--load=eager"],
            &parents[..],
            &[&third],
        ]
        .concat(),
    );
    wait_until_it_counts(&user, "web");
    user.kiln(&["rm", "--force", "web"]);

    // A full snapshot replaces the previous snapshot.
    let [merged, changes] = ["merged", "changes"].map(path);
    let to = ["snapshot", "merge", "--output", &merged];
    user.expect_failure(&[&to[..], &[&third]].concat(), 1, "KILN-E0510");
    let id = user.kiln(&[&to[..], &parents, &[&third]].concat());
    let inspect = |path: &str| -> Value {
        serde_json::from_str(&user.kiln(&["snapshot", "inspect", path])).unwrap()
    };
    let (new, last) = (inspect(&merged), inspect(&third));
    assert_eq!([&new["id"], &new["spec"]], [&last["id"], &last["spec"]]);
    assert_eq!(
        (&new["id"], &new["parent"]),
        (&json!(id.trim()), &Value::Null)
    );
    user.expect_failure(&[&to[..], &parents, &[&third]].concat(), 1, "KILN-E0503");
    let since = ["snapshot", "merge", "--since", &full, "--output", &changes];
    user.kiln(&[&since[..], &parents, &[&third]].concat());
    assert_eq!(inspect(&changes)["parent"], inspect(&full)["id"]);
    for name in [&first, &second, &third] {
        fs::remove_dir_all(name).unwrap();
    }
    user.kiln(&["snapshot", "restore", &merged]);
    wait_until_it_counts(&user, "web");
    user.kiln(&["rm", "--force", "web"]);
    user.kiln(&["snapshot", "restore", "--parent", &full, &changes]);
    wait_until_it_counts(&user, "web");
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

/// A guest script that writes a counter to the second disk with direct I/O.
const COUNT_ON_DISK: &str = "busybox mount -t devtmpfs none /dev; i=0; while true; do \
     echo $i | busybox dd of=/dev/vdb bs=512 conv=sync oflag=direct 2>/dev/null; \
     echo COUNT $(busybox head -n 1 /dev/vdb); i=$((i + 1)); busybox usleep 5000; done";

#[test]
#[ignore = "needs a lab host"]
fn several_vms_can_be_restored_with_their_disks() {
    let user = User::new();
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let [disk, overlay, template, changes] = ["disk", "overlay", "template", "changes"].map(path);
    File::create(&disk).unwrap().set_len(1 << 20).unwrap();
    let kept = format!("--disk=path={disk},overlay={overlay}");
    let how = ["run", "--detach", "--set=memory.track_changes=true"];
    user.run_script_with(&how, "web", COUNT_ON_DISK, &[&kept]);
    user.wait_for_output("web", "COUNT 20\r\n");
    user.kiln(&["snapshot", "create", "--with-disks", "web", &template]);
    user.kiln(&[
        "snapshot",
        "create",
        "--with-disks",
        "--parent",
        &template,
        "web",
        &changes,
    ]);
    let inspected = user.kiln(&["snapshot", "inspect", &changes]);
    let inspected: Value = serde_json::from_str(&inspected).unwrap();
    assert_eq!(inspected["disks"], json!(["disk1"]));

    // The first VM continues to run, and its overlay remains locked.
    let taken = ["snapshot", "restore", "--name=one", &template];
    user.expect_failure(&taken, 1, "KILN-E0403");
    let temporary = format!(
        "--disk=disk1=temporary_overlay={}",
        user.directory.display()
    );
    let restore = |name: &str, snapshot: &[&str]| {
        let name = format!("--name={name}");
        user.kiln(&[&["snapshot", "restore", &name, &temporary], snapshot].concat());
    };
    restore("one", &[&template]);
    restore("two", &["--parent", &template, &changes]);
    for name in ["one", "two"] {
        wait_until_it_counts(&user, name);
    }
    // A snapshot always contains a disk with a temporary overlay.
    let again = path("again");
    user.kiln(&["snapshot", "create", "two", &again]);
    user.kiln(&["rm", "--force", "two"]);
    restore("two", &[&again]);
    wait_until_it_counts(&user, "two");
    user.kiln(&["rm", "--force", "web", "one", "two"]);
    user.expect_no_vms();
}

/// Linux can terminate the process only after KVM has stopped waiting for a page. KVM must not wait
/// for a page that only this process could provide.
#[test]
#[ignore = "needs a lab host"]
fn a_process_can_be_killed_while_its_guest_waits_for_memory() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 20\r\n");
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web", snapshot]);
    user.kiln(&["rm", "--force", "web"]);
    for _ in 0..20 {
        user.kiln(&["snapshot", "restore", snapshot]);
        let process = user.inspect("web")["process"]["id"].clone();
        kill(&process);
        let path = format!("/proc/{process}");
        wait_until("the process has ended", || !fs::exists(&path).unwrap());
        user.kiln(&["rm", "web"]);
    }
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn only_an_eager_restore_does_not_require_the_snapshot_afterwards() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 20\r\n");
    let snapshot = user.directory.join("snapshot");
    let memory = snapshot.join("memory");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web", snapshot]);
    user.kiln(&["rm", "--force", "web"]);
    for load in ["eager", "lazy"] {
        user.kiln(&["snapshot", "restore", "--paused", "--load", load, snapshot]);
        let file = OpenOptions::new().write(true).open(&memory).unwrap();
        let size = file.metadata().unwrap().len();
        let content = fs::read(&memory).unwrap();
        file.set_len(0).unwrap();
        // The lazy restore may have detected the error already.
        let resumed = user.try_kiln(&["resume", "web"]);
        if load == "eager" {
            assert_eq!(resumed.code, Some(0), "{}", resumed.error);
            wait_until_it_counts(&user, "web");
        } else {
            let vm = user.wait_for_state("web", "stopped");
            assert_eq!(vm["stop"]["reason"], "failed", "{vm}");
            assert!(vm.to_string().contains("KILN-E0505"), "{vm}");
        }
        user.kiln(&["rm", "--force", "web"]);
        fs::write(&memory, content).unwrap();
        assert_eq!(fs::metadata(&memory).unwrap().len(), size);
    }
    user.expect_no_vms();
}
