//! Tests of files that the caller opens for `kiln`, because Kiln has no access to them.

use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
use std::process::Command;

use kiln_lab_files::{end_of, kiln_program, lab_kernel, lab_root_disk, run_program, wait_until};

use crate::user::{COUNT, User};

/// Returns a command of an unprivileged user with file descriptors that root has opened in a shell.
fn command_with(user: &User, redirections: &str, arguments: &str) -> Command {
    let group = fs::metadata("/dev/kvm").unwrap().gid();
    let program = kiln_program();
    let mut command = Command::new("sh");
    command.arg("-c").arg(format!(
        "exec setpriv --reuid=65534 --regid={group} --clear-groups {} {arguments} {redirections}",
        program.display()
    ));
    user.select_directories(&mut command);
    command
}

#[test]
#[ignore = "needs a lab host"]
fn an_unprivileged_user_runs_a_vm_with_passed_files() {
    let user = User::unprivileged();
    // The directory of the user is removed after the test, even if the test fails.
    let disk = user.directory.join("disk-of-root");
    File::create(&disk).unwrap().set_len(1 << 20).unwrap();
    fs::set_permissions(&disk, fs::Permissions::from_mode(0o600)).unwrap();
    let root = lab_root_disk();
    let files = format!("5<>{} 7<{}", disk.display(), root.display());
    let arguments = format!(
        "run --detach --name=web --memory=128MiB --kernel={} \
         --disk=read_only=true,path=/dev/fd/7 --disk=path=/dev/fd/5 \
         --extra-arguments='init=/bin/sh -- -c \"echo written | busybox dd of=/dev/vdb \
         bs=512 conv=sync,fsync; echo DONE; busybox sleep 1000\"'",
        lab_kernel().display()
    );
    // Without the files, the start fails and leaves no runtime files.
    let output = run_program(&mut command_with(&user, "7</dev/null", &arguments)).unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("KILN-E0416"), "{error}");
    assert_eq!(user.list(), []);

    let mut kiln = command_with(&user, &files, &arguments).spawn().unwrap();
    assert!(end_of(&mut kiln).unwrap().success());
    user.wait_for_output("web", "DONE");
    wait_until("the disk is written", || {
        fs::read(&disk).unwrap().starts_with(b"written")
    });

    // A new process requires the files again. Without them, the state of the VM does not change.
    user.kiln(&["stop", "--force", "web"]);
    user.expect_failure(&["start", "web"], 1, "file descriptor 5 was not passed");
    let mut kiln = command_with(&user, &files, "start web").spawn().unwrap();
    assert!(end_of(&mut kiln).unwrap().success());
    user.wait_for_state("web", "running");
    user.kiln(&["rm", "--force", "web"]);

    // A foreground VM uses the inherited descriptors directly, without a client that passes them.
    let arguments = format!(
        "run --memory=128MiB --kernel={} --disk=read_only=true,path=/dev/fd/7 \
         --disk=path=/dev/fd/5 --extra-arguments='init=/bin/sh -- -c \"busybox head -c 7 /dev/vdb; \
         busybox stty sane\"'",
        lab_kernel().display()
    );
    let output = run_program(&mut command_with(
        &user,
        &format!("{files} </dev/null"),
        &arguments,
    ))
    .unwrap();
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(printed.contains("written"), "{output:?}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_disk_keeps_its_layers_in_a_passed_snapshot() {
    let user = User::new();
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let [disk, first, second, snapshot] = ["disk", "first", "second", "snapshot"].map(path);
    File::create(&disk).unwrap().set_len(1 << 20).unwrap();
    let kept = format!("--disk=path={disk},overlay={first}");
    let script = "busybox mount -t devtmpfs none /dev; \
                  busybox grep -q written /dev/vdb && echo FOUND; \
                  echo written | busybox dd of=/dev/vdb bs=512 conv=sync,fsync; echo DONE; \
                  busybox sleep 1000";
    user.run_script_with(&["run", "--detach"], "web", script, &[&kept]);
    user.wait_for_output("web", "DONE\r\n");
    user.kiln(&["snapshot", "create", "--with-disks", "web", &snapshot]);
    user.kiln(&["rm", "--force", "web"]);

    let with_snapshot = |arguments: &str| {
        let program = kiln_program();
        let mut command = Command::new("sh");
        let program = program.display();
        command.arg("-c");
        command.arg(format!("exec {program} {arguments} 5<{snapshot}"));
        user.select_directories(&mut command);
        assert!(
            end_of(&mut command.spawn().unwrap()).unwrap().success(),
            "{arguments}"
        );
    };
    with_snapshot(&format!(
        "snapshot restore --disk=disk1=overlay={second} /dev/fd/5"
    ));
    let layers = &user.inspect("web")["spec"]["disks"][1]["layers"];
    assert_eq!(*layers, serde_json::json!(["/dev/fd/5/disk-disk1"]));

    // The new process needs the directory again.
    user.kiln(&["stop", "--force", "web"]);
    user.expect_failure(&["start", "web"], 1, "file descriptor 5 was not passed");
    with_snapshot("start web");
    user.wait_for_output("web", "FOUND\r\n");
    user.kiln(&["rm", "--force", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn an_unprivileged_user_restores_a_snapshot_of_root() {
    let user = User::unprivileged();
    let snapshot = user.directory.join("snapshot");
    let path = snapshot.to_str().unwrap();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 3");
    user.kiln(&["snapshot", "create", "web", path]);
    user.kiln(&["rm", "--force", "web"]);
    for (entry, mode) in [("state", 0o600), ("memory", 0o600), ("", 0o700)] {
        let entry = snapshot.join(entry);
        chown(&entry, Some(0), Some(0)).unwrap();
        fs::set_permissions(&entry, fs::Permissions::from_mode(mode)).unwrap();
    }
    user.expect_failure(&["snapshot", "restore", path], 1, "KILN-E0505");

    let files = format!("5<{path}/state 6<{path}/memory");
    let restore = format!(
        "snapshot restore --file={path}/state=/dev/fd/5 --file={path}/memory=/dev/fd/6 {path}"
    );
    let output = run_program(&mut command_with(&user, "5</dev/null", &restore));
    let error = String::from_utf8(output.unwrap().stderr).unwrap();
    assert!(error.contains("KILN-E0416"), "{error}");
    assert_eq!(user.list(), []);
    let mut kiln = command_with(&user, &files, &restore).spawn().unwrap();
    assert!(end_of(&mut kiln).unwrap().success());
    user.wait_for_output("web", "COUNT");
    user.kiln(&["rm", "--force", "web"]);
}
