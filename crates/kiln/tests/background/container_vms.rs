//! Tests of background VMs from container images.

use std::fs;
use std::io;

use kiln_lab_files::{end_of, wait_until};
use serde_json::json;

use crate::images::{IMAGE, import, vms_with_files};
use crate::user::{Outcome, User};

/// A program that keeps a file up to date, and saves another one when it is stopped with the signal
/// of the image.
const SERVICE: &str = "cat /saved; trap 'echo SAVED >/saved; exit 4' INT; echo READY; \
    while true; do busybox usleep 10000; done";

/// A program that writes a file, or prints that of an earlier start.
const FILE_SERVICE: &str = "if [ -e /saved ]; then echo FOUND $(cat /saved); \
    else echo kept >/saved; busybox sync; echo WRITTEN; fi; \
    while true; do busybox usleep 10000; done";

/// Returns a user with an image whose program is [`SERVICE`].
fn user_with_service() -> User {
    let user = User::new();
    let settings = json!({
        "Cmd": ["sh", "-c", SERVICE],
        "Env": ["GREETING=hello"],
        "StopSignal": "SIGINT",
    });
    import(&user, &settings);
    user
}

#[test]
#[ignore = "needs a lab host"]
fn a_background_vm_reports_the_exit_code_of_its_program() {
    let user = User::new();
    import(&user, &json!({}));
    let script = "echo output; echo error >&2; exit 3";
    let how = ["run", "--detach", "--name=job", IMAGE, "sh", "-c", script];
    assert_eq!(user.kiln(&how), "job\n");
    let vm = user.wait_for_state("job", "stopped");
    assert_eq!(vm["stop"]["reason"], "powered-off");
    assert_eq!(vm["stop"]["exit_code"], 3);
    assert!(user.kiln(&["ps"]).contains("stopped (exit code 3)"));
    // The console contains nothing else.
    assert_eq!(user.kiln(&["logs", "job"]), "output\nerror\n");
    user.kiln(&["rm", "job"]);

    user.kiln(&["run", "--detach", "--name=job", IMAGE, "absent"]);
    let vm = user.wait_for_state("job", "stopped");
    assert_eq!(vm["stop"]["exit_code"], 127);
    assert!(user.kiln(&["logs", "job"]).contains("absent"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_stopped_vm_keeps_its_files() {
    let user = user_with_service();
    user.kiln(&["create", "--name=db", IMAGE]);
    user.kiln(&["start", "db"]);
    user.wait_for_output("db", "READY\n");
    user.kiln(&["stop", "db"]);
    let vm = user.inspect("db");
    assert_eq!(vm["stop"]["reason"], "powered-off");
    assert_eq!(vm["stop"]["exit_code"], 4);
    user.kiln(&["start", "db"]);
    user.wait_for_output("db", "SAVED\nREADY\n");
    user.kiln(&["stop", "db"]);

    // The VM and its data also remain after a restart of the host.
    user.restart_host();
    assert_eq!(user.list(), [("db".to_owned(), "stopped".to_owned())]);
    user.kiln(&["start", "db"]);
    user.wait_for_output("db", "SAVED\nREADY\n");

    user.restart_host();
    let again = ["run", "--detach", "--name=db", IMAGE];
    user.expect_failure(&again, 5, "kiln rm db");
    user.kiln(&["rm", "db"]);
    assert_eq!(vms_with_files(&user), 0);
    user.kiln(&again);
    user.wait_for_output("db", "READY\n");
    assert!(!user.kiln(&["logs", "db"]).contains("SAVED"));
    user.kiln(&["rm", "--force", "db"]);
    user.expect_no_vms();
    assert_eq!(vms_with_files(&user), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn commands_forks_and_snapshots_work_with_images() {
    let user = user_with_service();
    let how = [
        "run",
        "--detach",
        "--name=web",
        "--set=lifecycle.forkable=true",
    ];
    user.kiln(&[&how[..], &[IMAGE]].concat());
    user.wait_for_output("web", "READY\n");
    let script = |vm: &str, script: &str| user.kiln(&["exec", vm, "--", "sh", "-c", script]);
    // A command has the environment of the program.
    let greeting = script("web", "echo $GREETING; echo web >/name");
    assert_eq!(greeting, "hello\n");

    // A snapshot after the fork would need the files of the VM, because the fork makes the overlay
    // a layer.
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web", snapshot]);
    user.kiln(&["fork", "web"]);
    assert_eq!(
        script("web-1", "cat /name; echo child >/name; cat /name"),
        "web\nchild\n"
    );
    assert_eq!(script("web", "cat /name"), "web\n");

    user.kiln(&["stop", "web"]);
    user.kiln(&["rm", "web"]);
    // The disk of the child has the overlay of its parent as a layer.
    let again = ["run", "--detach", "--name=web", IMAGE];
    user.expect_failure(&again, 5, "KILN-E0305");
    user.expect_failure(&["rm", "web"], 1, "`web-1`");
    user.kiln(&["stop", "web-1"]);
    assert_eq!(user.inspect("web-1")["stop"]["exit_code"], 4);
    user.kiln(&["start", "web-1"]);
    user.wait_for_output("web-1", "SAVED\nREADY\n");
    user.kiln(&["rm", "--force", "web-1"]);
    assert_eq!(vms_with_files(&user), 0);

    let overlay = user.directory.join("restored.overlay");
    let overlay = format!("--disk=root=overlay={}", overlay.display());
    user.kiln(&["snapshot", "restore", &overlay, snapshot]);
    assert_eq!(script("web", "cat /name"), "web\n");
    user.kiln(&["stop", "web"]);
    assert_eq!(user.inspect("web")["stop"]["exit_code"], 4);
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_vm_does_not_need_the_original_one() {
    let user = user_with_service();
    user.kiln(&["run", "--detach", "--name=web", IMAGE]);
    user.wait_for_output("web", "READY\n");
    let script = |vm: &str, script: &str| user.kiln(&["exec", vm, "--", "sh", "-c", script]);
    script("web", "echo web >/name");
    let snapshots = ["first", "merged"].map(|name| user.directory.join(name));
    let [first, merged] = snapshots.each_ref().map(|path| path.to_str().unwrap());
    user.kiln(&["snapshot", "create", "web", first]);
    user.kiln(&["snapshot", "merge", "--output", merged, first]);

    // The original VM continues to run, and each VM has a disk of its own.
    user.kiln(&["snapshot", "restore", "--name=one", first]);
    script("one", "echo one >/name");
    assert_eq!(script("web", "cat /name"), "web\n");
    assert_eq!(vms_with_files(&user), 2);

    user.kiln(&["rm", "--force", "web"]);
    user.kiln(&["snapshot", "restore", "--name=two", merged]);
    assert_eq!(script("two", "cat /name"), "web\n");
    for name in ["one", "two"] {
        user.kiln(&["stop", name]);
        assert_eq!(user.inspect(name)["stop"]["exit_code"], 4);
        user.kiln(&["start", name]);
        user.wait_for_output(name, "SAVED\nREADY\n");
    }
    assert_eq!(script("one", "cat /name"), "one\n");
    user.kiln(&["rm", "--force", "one", "two"]);
    assert_eq!(vms_with_files(&user), 0);

    // The name of the original VM is free again.
    user.kiln(&["snapshot", "restore", first]);
    assert_eq!(script("web", "cat /name"), "web\n");
    user.kiln(&["rm", "--force", "web"]);
    assert_eq!(vms_with_files(&user), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn the_api_can_create_a_vm_from_the_spec_of_an_image() {
    let user = user_with_service();
    let initramfs = user.directory.join("web.cpio");
    let write = format!("--write-initramfs={}", initramfs.display());
    let spec = user.kiln(&["image", "spec", &write, "--name=web", IMAGE]);
    let file = user.directory.join("web.json");
    fs::write(&file, spec).unwrap();
    user.kiln(&["run", "--detach", "--file", file.to_str().unwrap()]);
    user.wait_for_output("web", "READY\n");
    user.kiln(&["stop", "web"]);
    assert_eq!(user.inspect("web")["stop"]["exit_code"], 4);
    user.kiln(&["rm", "web"]);
    // The file belongs to the user.
    assert!(initramfs.exists());

    // Without a file from the failed command, the user can repeat it.
    fs::remove_file(&initramfs).unwrap();
    let invalid = ["image", "spec", &write, "--name=web", "--cpus=0", IMAGE];
    user.expect_failure(&invalid, 2, "KILN-E02");
    assert!(!initramfs.exists());
}

#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_without_all_its_files_is_not_created() {
    let user = user_with_service();
    let tracked = "--set=memory.track_changes=true";
    user.kiln(&["run", "--detach", tracked, "--name=web", IMAGE]);
    user.wait_for_output("web", "READY\n");
    let first = user.directory.join("first");
    user.kiln(&["snapshot", "create", "web", first.to_str().unwrap()]);
    // The command cannot read this initramfs. The guest no longer needs it.
    let initramfs = user.directory.join("images/vms/web/initramfs.cpio");
    let original = user.directory.join("original.cpio");
    fs::rename(&initramfs, &original).unwrap();
    fs::create_dir(&initramfs).unwrap();
    let snapshot = user.directory.join("snapshot");
    let create = ["snapshot", "create", "web", snapshot.to_str().unwrap()];
    user.expect_failure(&create, 3, "to add the initramfs");
    assert!(!snapshot.exists());
    fs::remove_dir(&initramfs).unwrap();
    // The last snapshot of the VM is still the first one.
    let second = user.directory.join("second");
    let [first, second] = [&first, &second].map(|path| path.to_str().unwrap());
    let outcome = user.try_kiln(&["snapshot", "create", "--parent", first, "web", second]);
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
    assert!(outcome.error.contains("neither reboot nor start again"));
    fs::rename(&original, &initramfs).unwrap();
    user.kiln(&create);
    user.kiln(&["rm", "--force", "web"]);

    let saved = snapshot.join("initramfs");
    fs::remove_file(&saved).unwrap();
    fs::create_dir(&saved).unwrap();
    let merged = user.directory.join("merged");
    let output = format!("--output={}", merged.display());
    let merge = ["snapshot", "merge", &output, snapshot.to_str().unwrap()];
    user.expect_failure(&merge, 3, "to add the initramfs");
    assert!(!merged.exists());
}

/// Otherwise, a restore on another host would lack the initramfs, although the exit code was 0.
#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_is_complete_even_if_nobody_reads_its_id() {
    let user = user_with_service();
    user.kiln(&["run", "--detach", "--name=web", IMAGE]);
    user.wait_for_output("web", "READY\n");
    let snapshot = user.directory.join("snapshot");
    let mut create = user.command(&["snapshot", "create", "web", snapshot.to_str().unwrap()]);
    let (reader, closed) = io::pipe().unwrap();
    drop(reader);
    assert!(
        end_of(&mut create.stdout(closed).spawn().unwrap())
            .unwrap()
            .success()
    );
    let original = user.directory.join("images/vms/web/initramfs.cpio");
    let saved = fs::read(snapshot.join("initramfs")).unwrap();
    assert_eq!(saved, fs::read(original).unwrap());
    user.kiln(&["rm", "--force", "web"]);
}

/// Two hosts that share the image store, such as in a home directory on a network file system. A
/// runtime directory of its own stands for the second host.
#[test]
#[ignore = "needs a lab host"]
fn a_migrated_vm_keeps_its_files_in_a_shared_store() {
    let source = User::new();
    import(&source, &json!({ "Cmd": ["sh", "-c", FILE_SERVICE] }));
    // The destination can use the name of the source, whose record it then replaces.
    for (name, code, error) in [("moved", 1, "KILN-E0403"), ("web", 5, "KILN-E0305")] {
        let destination = User::new();
        let at_destination = |arguments: &[&str]| {
            let mut command = destination.command(arguments);
            command.env("KILN_IMAGES", source.directory.join("images"));
            let outcome = Outcome::of(command);
            assert_eq!(outcome.code, Some(0), "{arguments:?}: {outcome:?}");
            outcome.output
        };
        source.kiln(&["run", "--detach", "--name=web", IMAGE]);
        source.wait_for_output("web", "WRITTEN\n");
        at_destination(&["serve", "--detach", "--name", name]);
        let socket = destination.directory.join("kiln").join(name);
        let socket = socket.join("api.sock");
        source.kiln(&["migrate", "web", socket.to_str().unwrap()]);
        source.expect_no_vms();
        let overlay = source.directory.join("images/vms/web");
        assert!(overlay.is_dir());

        // The guest reads the file again from the disk after each start.
        at_destination(&["stop", "--force", name]);
        // Only the record of the stopped VM shows that it needs the files.
        source.expect_failure(&["rm", "web"], code, error);
        let again = ["run", "--detach", "--name=web", IMAGE];
        source.expect_failure(&again, 5, "KILN-E0305");
        at_destination(&["start", name]);
        wait_until("the file", || {
            at_destination(&["logs", name]).contains("FOUND kept\n")
        });
        at_destination(&["rm", "--force", name]);
        assert_eq!(vms_with_files(&source), 0);
        destination.expect_no_vms();
    }
}
