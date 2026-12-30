//! Tests of live fork through the command line.

use std::fs::{self, File};
use std::io::Read;
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{self, Stdio};
use std::thread;
use std::time::Duration;

use kiln_lab_files::{end_of, wait_until};
use nix::sched::{CloneFlags, unshare};
use serde_json::{Value, json};

use crate::kill;
use crate::snapshots::wait_until_it_counts;
use crate::user::{COUNT, User};

/// The options for a VM that supports fork.
const FORKABLE: &str = "--set=lifecycle.forkable=true";

/// A guest script that greets each vsock client.
const GREET: &str = "busybox nc -lk -p 7000 -e busybox echo HELLO & echo READY; wait";

/// A guest script that prints the contents of the second disk, and then writes a counter to it with
/// direct I/O.
const COUNT_ON_DISK: &str = "busybox mount -t devtmpfs none /dev; \
     echo FOUND $(busybox head -n 1 /dev/vdb | busybox tr -d '\\000'); i=0; while true; do \
     echo $i | busybox dd of=/dev/vdb bs=512 conv=sync oflag=direct 2>/dev/null; \
     echo COUNT $(busybox head -n 1 /dev/vdb); i=$((i + 1)); busybox usleep 5000; done";

/// Returns the recorded spec of a VM, which Kiln uses for the next start.
fn recorded_spec(user: &User, name: &str) -> Value {
    let path = user.directory.join("kiln").join(name).join("vm.json");
    let mut vm: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    vm["spec"].take()
}

#[test]
#[ignore = "needs a lab host"]
fn a_command_changes_several_vms() {
    let user = User::new();
    user.run_script(&["run", "--detach", FORKABLE], "base", COUNT);
    user.wait_for_output("base", "COUNT 3\r\n");
    user.kiln(&["fork", "--name=web-1", "--name=web-2", "base"]);
    user.kiln(&["fork", "--count=40", "base"]);
    user.kiln(&["pause", "web-1", "web-2", "base"]);
    let list = user.list();
    assert_eq!(list.len(), 43);
    assert_eq!(
        list.iter().filter(|(_, state)| state == "paused").count(),
        3
    );

    // The names are resolved before the first removal, after which `web` would be unique.
    let outcome = user.try_kiln(&["rm", "--force", "web-1", "web", "absent"]);
    assert_eq!(outcome.code, Some(4), "{outcome:?}");
    for error in ["web: `web` is ambiguous", "absent: "] {
        assert!(outcome.error.contains(error), "{outcome:?}");
    }
    let children = (1..=40).map(|number| format!("base-{number}"));
    let names: Vec<_> = ["base", "web-2"]
        .map(str::to_owned)
        .into_iter()
        .chain(children)
        .collect();
    let mut left: Vec<_> = user.list().into_iter().map(|(name, _)| name).collect();
    left.sort_unstable();
    let mut expected = names.clone();
    expected.sort_unstable();
    assert_eq!(left, expected);

    let mut command = vec!["rm", "--force"];
    command.extend(names.iter().map(String::as_str));
    user.kiln(&command);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn forked_vms_keep_their_disks_after_a_restart() {
    let user = User::new();
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let [disk, overlay] = ["disk", "web.overlay"].map(path);
    File::create(&disk).unwrap().set_len(1 << 20).unwrap();
    let kept = format!("--disk=path={disk},overlay={overlay}");
    let how = ["run", "--detach", "--vsock=cid=5", FORKABLE];
    user.run_script_with(&how, "web", COUNT_ON_DISK, &[&kept]);
    user.wait_for_output("web", "COUNT 20\r\n");

    assert_eq!(user.kiln(&["fork", "--count=2", "web"]), "web-1\nweb-2\n");
    // A fork does not freeze an overlay without changes.
    let count = |name| user.kiln(&["logs", name]).matches("COUNT").count();
    let before = count("web");
    wait_until("it writes again", || count("web") > before + 2);
    let directory = user.directory.to_str().unwrap();
    let temporary = [
        "fork",
        "--name=red",
        "--temporary-overlays",
        directory,
        "web",
    ];
    assert_eq!(user.kiln(&temporary), "red\n");
    assert_eq!(user.kiln(&["fork", "web-1"]), "web-1-1\n");
    let all = ["web", "web-1", "web-2", "red", "web-1-1"];
    for name in all {
        if name != "web" {
            wait_until_it_counts(&user, name);
        }
        let spec = user.inspect(name)["spec"].take();
        // Two processes compute this value independently.
        assert_eq!(recorded_spec(&user, name), spec, "{name}");
    }
    let disk_of = |name: &str| user.inspect(name)["spec"]["disks"][1].take();
    let first = [path("web.overlay")];
    let child = disk_of("web-2");
    assert_eq!(child["overlay"], path("web.overlay.3"), "{child}");
    assert_eq!(child["layers"], json!(first), "{child}");
    assert_eq!(disk_of("red")["temporary_overlay"], directory);
    assert_eq!(disk_of("red")["layers"].as_array().unwrap().len(), 2);
    let vsock = user.inspect("web-2")["spec"]["vsock"].take();
    assert_eq!(vsock["socket"], path("kiln/web-2/vsock.sock"));
    UnixStream::connect(path("kiln/web-2/vsock.sock")).unwrap();

    // The disks of the VMs are independent now, and contain the data of each guest.
    kill(&user.inspect("web")["process"]["id"]);
    for name in ["web", "web-1"] {
        user.kiln(&["stop", "--force", name]);
        user.kiln(&["start", name]);
        // In the previous boot, the guest of `web` printed that the disk was empty.
        wait_until("the disk is as it was", || {
            let output = user.kiln(&["logs", name]);
            let found = output.lines().rfind(|line| line.starts_with("FOUND"));
            let number = found.and_then(|line| line.trim_start_matches("FOUND ").parse().ok());
            number.is_some_and(|number: u32| number >= 20)
        });
    }
    for name in all {
        user.kiln(&["rm", "--force", name]);
    }
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_vm_can_be_forked_again_after_a_merge_of_its_layers() {
    let user = User::new();
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let [disk, overlay, merged] = ["disk", "web.overlay", "merged"].map(path);
    File::create(&disk).unwrap().set_len(1 << 20).unwrap();
    let kept = format!("--disk=path={disk},overlay={overlay}");
    user.run_script_with(
        &["run", "--detach", FORKABLE],
        "web",
        COUNT_ON_DISK,
        &[&kept],
    );
    let count = || user.kiln(&["logs", "web"]).matches("COUNT").count();
    let write_and_fork = || {
        let before = count();
        wait_until("it writes", || count() > before + 2);
        let forked = user.try_kiln(&["fork", "--name=child", "web"]);
        if forked.code == Some(0) {
            user.kiln(&["rm", "--force", "child"]);
        }
        (forked.code, forked.error)
    };
    let success = (Some(0), String::new());
    for _ in 0..16 {
        assert_eq!(write_and_fork(), success);
    }
    let (_, refused) = write_and_fork();
    assert!(refused.contains("kiln disk merge --vm"), "{refused}");

    user.kiln(&["disk", "merge", "--output", &merged, "--vm", "web"]);
    let layers = |spec: &Value| spec["disks"][1]["layers"].clone();
    let spec = user.inspect("web")["spec"].take();
    assert_eq!(layers(&spec), json!([merged]));
    assert_eq!(recorded_spec(&user, "web"), spec);
    let again = path("again");
    let repeated = ["disk", "merge", "--output", &again, "--vm=web"];
    user.expect_failure(&repeated, 2, "several layers");
    assert!(!fs::exists(&again).unwrap());
    assert_eq!(write_and_fork(), success);

    // The merged layer and those above it contain all writes of the guest.
    user.kiln(&["stop", "--force", "web"]);
    let last = |kind: &str| {
        let output = user.kiln(&["logs", "web"]);
        let mut numbers = output.lines().filter_map(|line| line.strip_prefix(kind));
        numbers
            .next_back()
            .and_then(|line| line.trim().parse::<u32>().ok())
    };
    let written = last("COUNT ").unwrap();
    user.kiln(&["start", "web"]);
    wait_until("the disk is as it was", || last("FOUND ") >= Some(written));
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_vm_can_be_forked_again_after_a_merge_of_its_temporary_overlays() {
    let user = User::new();
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let [disk, directory, first, second] = ["disk", "overlays", "first", "second"].map(path);
    File::create(&disk).unwrap().set_len(1 << 20).unwrap();
    fs::create_dir(&directory).unwrap();
    let discarded = format!("--disk=path={disk},temporary_overlay={directory}");
    let how = ["run", "--detach", FORKABLE];
    user.run_script_with(&how, "web", COUNT_ON_DISK, &[&discarded]);
    let last = |kind: &str| {
        let output = user.kiln(&["logs", "web"]);
        let numbers = output.lines().filter_map(|line| line.strip_prefix(kind));
        let mut numbers = numbers.filter_map(|number| number.trim().parse::<u32>().ok());
        numbers.next_back()
    };
    let write_and_fork = || {
        let before = last("COUNT ");
        wait_until("it writes", || {
            last("COUNT ") > before.map(|count| count + 2)
        });
        let forked = user.try_kiln(&["fork", "--name=child", "web"]);
        if forked.code == Some(0) {
            user.kiln(&["rm", "--force", "child"]);
        }
        forked.code
    };
    for _ in 0..16 {
        assert_eq!(write_and_fork(), Some(0));
    }
    assert_ne!(write_and_fork(), Some(0));

    let layers = || user.inspect("web")["spec"]["disks"][1]["layers"].take();
    user.kiln(&["disk", "merge", "--output", &first, "--vm=web"]);
    assert_eq!(layers(), json!([first]));
    assert_eq!(write_and_fork(), Some(0));
    let written = last("COUNT ");
    assert_eq!(write_and_fork(), Some(0));
    // The layers above the merged one have no path.
    user.kiln(&["disk", "merge", "--output", &second, "--vm=web"]);
    assert_eq!(layers(), json!([second]));
    assert!(!fs::exists(format!("{second}.unlisted")).unwrap());
    assert_eq!(
        recorded_spec(&user, "web"),
        user.inspect("web")["spec"].take()
    );

    // The spec contains the writes until the last merge.
    user.kiln(&["stop", "--force", "web"]);
    user.kiln(&["start", "web"]);
    wait_until("the disk has the merged layer", || {
        last("FOUND ") >= written
    });
    user.kiln(&["rm", "--force", "web"]);
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn children_have_separate_networks() {
    // This thread and its child processes have a private network namespace as their host.
    unshare(CloneFlags::CLONE_NEWNET).unwrap();
    let user = User::new();
    let how = ["run", "--detach", "--net=backend=automatic", FORKABLE];
    user.run_script(&how, "web", GREET);
    // The kernel prints its command line, which contains the script.
    user.wait_for_output("web", "\nREADY");
    user.kiln(&["fork", "-n2", "web"]);
    let mut addresses = Vec::new();
    for name in ["web", "web-1", "web-2"] {
        let address = user.inspect(name)["addresses"]["net0"].take();
        let address = address.as_str().unwrap().to_owned();
        let mut greeting = String::new();
        wait_until("a greeting", || {
            let stream = TcpStream::connect((&*address, 7000));
            stream.is_ok_and(|mut stream| stream.read_to_string(&mut greeting).is_ok())
        });
        assert_eq!(greeting, "HELLO\n", "{name}");
        addresses.push(address);
    }
    addresses.sort();
    addresses.dedup();
    assert_eq!(addresses.len(), 3);
    for name in ["web", "web-1", "web-2"] {
        user.kiln(&["rm", "--force", name]);
    }
    user.expect_no_vms();
}

/// A control group that is removed on drop, after the end of its processes.
struct ControlGroup(PathBuf);

impl ControlGroup {
    fn new() -> Self {
        let path = PathBuf::from(format!("/sys/fs/cgroup/kiln-forks-{}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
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

#[test]
#[ignore = "needs a lab host"]
fn a_paused_child_can_be_moved_to_another_control_group() {
    // The user is dropped first, and with it the process in the group.
    let group = ControlGroup::new();
    let user = User::new();
    user.run_script(&["run", "--detach", FORKABLE], "web", COUNT);
    user.wait_for_output("web", "COUNT 3\r\n");
    user.kiln(&["fork", "--paused", "web"]);
    let id = user.inspect("web-1")["process"]["id"].to_string();
    fs::write(group.0.join("cgroup.procs"), &id).unwrap();
    let memory = || -> u64 {
        let size = fs::read_to_string(group.0.join("memory.current")).unwrap();
        size.trim_end().parse().unwrap()
    };
    let before = memory();
    user.kiln(&["resume", "web-1"]);
    wait_until_it_counts(&user, "web-1");
    assert!(memory() > before);
    let members = fs::read_to_string(group.0.join("cgroup.procs")).unwrap();
    assert_eq!(members, format!("{id}\n"));
    user.kiln(&["rm", "--force", "web-1", "web"]);
}

#[test]
#[ignore = "needs a lab host"]
fn children_of_several_requests_share_one_point_in_time() {
    let user = User::new();
    user.run_script(&["run", "--detach", FORKABLE], "web", COUNT);
    user.wait_for_output("web", "COUNT 20\r\n");
    let names = user.kiln(&["fork", "--paused", "--count=65", "web"]);
    let names: Vec<_> = names.lines().collect();
    assert_eq!((names.len(), names[64]), (65, "web-65"));
    let states = user.list();
    let paused = states.iter().filter(|(_, state)| state == "paused");
    assert_eq!(paused.count(), 65);
    assert_eq!(user.inspect("web")["state"], "running");
    // The first and the last child continue with the same number.
    let next = |name: &str| -> Option<u32> {
        user.kiln(&["resume", name]);
        let mut number = None;
        wait_until("a number", || {
            let output = user.kiln(&["logs", name]);
            // The last line can be incomplete.
            let mut lines = output
                .split_inclusive('\n')
                .filter(|line| line.ends_with('\n'));
            number = lines.find_map(|line| line.strip_prefix("COUNT ")?.trim_end().parse().ok());
            number.is_some()
        });
        number
    };
    assert_eq!(next("web-1"), next("web-65"));
    for name in names.iter().chain([&"web"]) {
        user.kiln(&["rm", "--force", name]);
    }
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn failed_forks_leave_no_files() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "other", COUNT);
    user.expect_failure(&["fork", "other"], 1, "KILN-E0511");
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    File::create(path("disk"))
        .unwrap()
        .set_len(1 << 20)
        .unwrap();
    let kept = format!("--disk=path={},overlay={}", path("disk"), path("overlay"));
    user.run_script_with(&["create", FORKABLE], "web", COUNT, &[&kept]);
    user.expect_failure(&["fork", "web"], 5, "cannot be forked");
    user.kiln(&["start", "web"]);
    for (arguments, code, error) in [
        (&["--name=other"][..], 5, "KILN-E0305"),
        (&["--name=a", "--name=a"], 5, "KILN-E0305"),
        (&["--name=no/name"], 2, "a name has"),
        (&["--net=net0=tap0"], 2, "net0"),
        (&["--temporary-overlays=/none"], 1, "/none"),
    ] {
        user.expect_failure(&[&["fork"], arguments, &["web"]].concat(), code, error);
    }
    let files = fs::read_dir(&user.directory).unwrap();
    assert_eq!(
        files.count(),
        4,
        "the disk, its overlay, the VMs and the image store"
    );
    let states = user.list();
    assert_eq!(states.len(), 2, "{states:?}");
    user.kiln(&["rm", "--force", "web", "other"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_outlives_the_terminal_and_its_parent() {
    let user = User::new();
    let mut parent = user.script_command(&["run", FORKABLE], "web", COUNT, &[]);
    let output = user.directory.join("output");
    let parent = parent.stdout(File::create(&output).unwrap());
    let mut parent = parent.stderr(Stdio::null()).spawn().unwrap();
    wait_until("it counts", || {
        let output = fs::read(&output).unwrap();
        String::from_utf8_lossy(&output).contains("COUNT 20\r\n")
    });
    user.kiln(&["fork", "web"]);
    wait_until_it_counts(&user, "web-1");
    let spec = user.inspect("web-1")["spec"].take();
    assert_eq!(spec["serial"]["keep"], "4MiB", "{spec}");
    kill(&json!(parent.id()));
    end_of(&mut parent).unwrap();
    let count = || user.kiln(&["logs", "web-1"]).matches("COUNT").count();
    let before = count();
    wait_until("the child still counts", || count() > before + 2);
    user.kiln(&["rm", "--force", "web-1", "web"]);
    user.expect_no_vms();
}
