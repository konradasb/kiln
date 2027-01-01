//! Tests of changes to the number of vCPUs, the memory size, the disk size and the rate limits of a
//! running VM.

use std::fs::File;

use kiln_lab_files::wait_until;

use crate::user::{AGENT, COUNT, User};

#[test]
#[ignore = "needs a lab host"]
fn guest_memory_grows_and_shrinks() {
    let user = User::new();
    user.run_script(&["run", "--detach", "--set=memory.max=1GiB"], "web", COUNT);
    assert_eq!(user.inspect("web")["memory"]["size"], "128MiB");
    // Before the driver is loaded, the guest has only its boot memory.
    user.kiln(&["resize", "web", "--memory=512MiB"]);
    assert_eq!(user.inspect("web")["spec"]["memory"]["size"], "512MiB");
    wait_until("more memory", || {
        user.inspect("web")["memory"]["size"] == "512MiB"
    });
    let refused = ["resize", "web", "--memory=2GiB"];
    user.expect_failure(&refused, 2, "to 1GiB, in steps of 2MiB");
    user.kiln(&["resize", "web", "--memory=128MiB"]);
    wait_until("less memory", || {
        user.inspect("web")["memory"]["size"] != "512MiB"
    });
    user.kiln(&["rm", "--force", "web"]);

    user.run_script(&["run", "--detach"], "web", COUNT);
    user.expect_failure(&refused, 2, "memory.max");
}

/// The guest agent brings the additional vCPUs online.
#[test]
#[ignore = "needs a lab host"]
fn the_number_of_vcpus_can_be_changed() {
    let user = User::new();
    let how = ["run", "--detach", "--vsock=cid=5", "--set=cpu.max=4"];
    user.run_script(&how, "web", AGENT);
    let online = || {
        let processors = user.kiln(&["exec", "web", "--", "busybox", "nproc"]);
        processors.trim().parse::<u32>().unwrap()
    };
    assert_eq!(
        (user.inspect("web")["cpu"]["count"].as_u64(), online()),
        (Some(1), 1)
    );
    for count in [4, 2, 3] {
        user.kiln(&["resize", "web", &format!("--cpus={count}")]);
        assert_eq!(user.inspect("web")["spec"]["cpu"]["count"], count);
        wait_until("the vCPUs", || {
            user.inspect("web")["cpu"]["count"] == count && online() == count
        });
    }
    user.kiln(&["stop", "--force", "web"]);
    user.kiln(&["start", "web"]);
    assert_eq!(user.inspect("web")["spec"]["cpu"]["count"], 3);
    let refused = ["resize", "web", "--cpus=5"];
    user.expect_failure(&refused, 2, "from 1 to 4");
    user.kiln(&["rm", "--force", "web"]);

    user.run_script(&["run", "--detach"], "web", COUNT);
    user.expect_failure(&refused, 2, "cpu.max");
}

#[test]
#[ignore = "needs a lab host"]
fn a_disk_can_be_resized() {
    let user = User::new();
    let path = user.directory.join("disk");
    File::create(&path).unwrap().set_len(1 << 20).unwrap();
    let disk = format!("--disk=id=data,path={}", path.display());
    user.run_script_with(&["run", "--detach"], "web", COUNT, &[&disk]);
    assert_eq!(user.inspect("web")["disks"]["data"]["size"], "1MiB");
    user.kiln(&["resize", "web", "--disk=data=2MiB"]);
    assert_eq!(user.inspect("web")["disks"]["data"]["size"], "2MiB");
    assert_eq!(path.metadata().unwrap().len(), 2 << 20);
    user.expect_failure(
        &["resize", "web", "--disk=data=1MiB"],
        1,
        "reduce the file system in the guest",
    );
    user.expect_failure(&["resize", "web", "--disk=data=2"], 2, "no unit");
    user.expect_failure(
        &["resize", "web", "--disk=vdb=2MiB"],
        2,
        "its disks: `disk0`, `data`",
    );
    user.expect_failure(&["resize", "web"], 2, "--memory");
    user.kiln(&["rm", "--force", "web"]);
}

/// The new size is in the header of the overlay, which the control thread writes. Without
/// `lifecycle.forkable` and `lifecycle.hotplug`, this thread has the narrowest system call filter.
#[test]
#[ignore = "needs a lab host"]
fn a_vm_without_forks_and_hotplug_survives_the_growth_of_an_overlay() {
    let user = User::new();
    let path = user.directory.join("disk");
    File::create(&path).unwrap().set_len(1 << 20).unwrap();
    let overlay = user.directory.join("overlay");
    let files = format!("path={},overlay={}", path.display(), overlay.display());
    let disk = format!("--disk=id=data,{files}");
    user.run_script_with(&["run", "--detach"], "web", COUNT, &[&disk]);
    user.kiln(&["resize", "web", "--disk=data=2MiB"]);
    let vm = user.inspect("web");
    assert_eq!(
        (&vm["state"], &vm["disks"]["data"]["size"]),
        (&"running".into(), &"2MiB".into())
    );
    user.kiln(&["rm", "--force", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn a_fork_has_a_disk_of_the_same_size() {
    let user = User::new();
    let path = user.directory.join("disk");
    File::create(&path).unwrap().set_len(1 << 20).unwrap();
    let overlay = user.directory.join("overlay");
    let files = format!("path={},overlay={}", path.display(), overlay.display());
    let disk = format!("--disk=id=data,{files},size=2MiB");
    let run = ["run", "--detach", "--set=lifecycle.forkable=true"];
    user.run_script_with(&run, "web", COUNT, &[&disk]);
    assert_eq!(user.inspect("web")["disks"]["data"]["size"], "2MiB");
    user.kiln(&["resize", "web", "--disk=data=2GiB"]);
    user.kiln(&["fork", "--name=child", "web"]);
    for name in ["web", "child"] {
        assert_eq!(user.inspect(name)["disks"]["data"]["size"], "2GiB");
    }
    user.kiln(&["resize", "child", "--disk=data=3GiB"]);
    assert_eq!(user.inspect("web")["disks"]["data"]["size"], "2GiB");
    user.expect_failure(
        &["resize", "web", "--disk=data=1GiB"],
        1,
        "a disk with an overlay can only grow",
    );
    assert_eq!(path.metadata().unwrap().len(), 1 << 20);
    user.kiln(&["rm", "--force", "web", "child"]);

    // Without an overlay, the disk would have to change its image.
    let disk = format!("--disk=path={},size=2MiB", path.display());
    let refused = ["run", "--kernel=none", &disk];
    user.expect_failure(&refused, 2, "`disks[0].size`: only a disk with an overlay");
}

#[test]
#[ignore = "needs a lab host"]
fn rate_limits_change_by_their_spec_names() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.kiln(&[
        "update",
        "web",
        "--set=disks.disk0.rate_limit={\"bandwidth\":\"50MiB\"}",
        "--set=serial.rate_limit.bandwidth=1MiB",
    ]);
    let spec = user.inspect("web")["spec"].clone();
    assert_eq!(spec["disks"][0]["rate_limit"]["bandwidth"], "50MiB");
    assert_eq!(spec["serial"]["rate_limit"]["bandwidth"], "1MiB");
    // A snapshot contains the new limits.
    let directory = user.directory.join("limited");
    let directory = directory.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web", directory]);
    let saved = user.kiln(&["snapshot", "inspect", directory]);
    assert!(saved.contains("50MiB"), "{saved}");
    user.kiln(&["update", "web", "--set=disks.disk0.rate_limit={}"]);
    assert!(user.inspect("web")["spec"]["disks"][0]["rate_limit"].is_null());
    let zero = ["update", "web", "--set=serial.rate_limit.bandwidth=0MiB"];
    user.expect_failure(&zero, 2, "a rate of zero");
    let unknown = ["update", "web", "--set=rate_limits.all.operations=5"];
    user.expect_failure(&unknown, 2, "no rate limit `all`; existing: none");
}
