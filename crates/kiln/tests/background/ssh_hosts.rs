//! Tests of VMs on other hosts. A stand-in for `ssh` runs the command line on this host, as another
//! user with a separate runtime directory. `kiln-ssh-hosts` has a test with a real connection.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::{env, fs, thread};

use serde_json::Value;

use crate::migration::wait_for_vm;
use crate::user::{AGENT, COUNT, Outcome, User, wait};

/// A user without VMs, and the users of the hosts `fra1` and `fra2`.
struct Hosts {
    /// The user who runs the commands.
    client: User,
    /// The user on each host.
    hosts: [User; 2],
}

impl Hosts {
    fn new() -> Self {
        let hosts = Self {
            client: User::new(),
            hosts: [User::new(), User::new()],
        };
        let programs = hosts.client.directory.join("programs");
        fs::create_dir(&programs).unwrap();
        // The words after `--` are the destination and the command line.
        let mut ssh = "#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done\ncase $2 in\n".to_owned();
        for (name, host) in ["fra1", "fra2"].iter().zip(&hosts.hosts) {
            let directory = host.directory.display();
            let program = host.program.parent().unwrap().display();
            let case = format!(
                "root@{name}) export XDG_RUNTIME_DIR={directory} KILN_IMAGES={directory}/images \
                 PATH={program}:$PATH ;;\n"
            );
            ssh.push_str(&case);
        }
        ssh.push_str("*) echo 'ssh: No route to host' >&2; exit 255 ;;\nesac\nexec sh -c \"$3\"\n");
        let path = programs.join("ssh");
        fs::write(&path, ssh).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["fra1", "fra2"] {
            let destination = format!("root@{name}");
            assert_eq!(hosts.kiln(&["host", "add", name, &destination]), "");
        }
        hosts
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = self.client.command(arguments);
        let programs = self.client.directory.join("programs");
        let path = env::var("PATH").unwrap_or_default();
        command
            .env("PATH", format!("{}:{path}", programs.display()))
            .env("XDG_CONFIG_HOME", &programs);
        command
    }

    fn try_kiln(&self, arguments: &[&str]) -> Outcome {
        Outcome::of(self.command(arguments))
    }

    fn kiln(&self, arguments: &[&str]) -> String {
        let outcome = self.try_kiln(arguments);
        let result = (outcome.code, &*outcome.error);
        assert_eq!(result, (Some(0), ""), "{arguments:?}: {outcome:?}");
        outcome.output
    }
}

/// A process that is killed on drop.
struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn commands_control_the_vms_of_a_host() {
    let hosts = Hosts::new();
    let [fra1, _] = &hosts.hosts;
    fra1.run_script(&["run", "--detach", "--vsock=cid=3"], "web", AGENT);

    let run =
        |script: &str| hosts.try_kiln(&["exec", "--wait=60", "fra1/web", "--", "sh", "-c", script]);
    let outcome = run("echo out; echo err >&2; exit 7");
    assert_eq!(outcome.code, Some(7), "{outcome:?}");
    assert_eq!((&*outcome.output, &*outcome.error), ("out\n", "err\n"));

    let mut command = hosts.command(&["exec", "fra1/web", "--", "cat"]);
    let mut cat = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let sent = vec![b'x'; 5_000_000];
    let mut input = cat.stdin.take().unwrap();
    let copy = sent.clone();
    let writer = thread::spawn(move || input.write_all(&copy).unwrap());
    let mut received = Vec::new();
    cat.stdout
        .take()
        .unwrap()
        .read_to_end(&mut received)
        .unwrap();
    writer.join().unwrap();
    assert!(cat.wait().unwrap().success());
    assert!(received == sent, "{} bytes", received.len());

    // The paths without a VM are on the client.
    let file = hosts.client.directory.join("file");
    fs::write(&file, "content").unwrap();
    assert_eq!(run("mount -t tmpfs none /tmp").code, Some(0));
    hosts.kiln(&["cp", file.to_str().unwrap(), "fra1/web:/tmp/file"]);
    let copy = hosts.client.directory.join("copy");
    hosts.kiln(&["cp", "fra1/web:/tmp/file", copy.to_str().unwrap()]);
    assert_eq!(fs::read_to_string(copy).unwrap(), "content");
    let snapshot = hosts.client.directory.join("saved");
    hosts.kiln(&["snapshot", "create", "fra1/web", snapshot.to_str().unwrap()]);
    assert!(snapshot.is_dir());

    // The process of a stopped VM may not exist, and `kiln start` creates another one.
    hosts.kiln(&["stop", "--force", "fra1/w"]);
    assert_eq!(fra1.list(), [("web".to_owned(), "stopped".to_owned())]);
    hosts.kiln(&["start", "fra1/web"]);
    assert_eq!(run("true").code, Some(0));
    let refused = hosts.try_kiln(&["rm", "fra1/web"]);
    assert_eq!(refused.code, Some(5), "{refused:?}");
    assert!(
        refused.error.contains("kiln --host fra1 stop web"),
        "{refused:?}"
    );
    hosts.kiln(&["rm", "--force", "fra1/web"]);
    fra1.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn all_hosts_are_listed() {
    let hosts = Hosts::new();
    let [fra1, fra2] = &hosts.hosts;
    fra1.run_script(&["create"], "web", COUNT);
    fra2.run_script(&["run", "--detach"], "web", COUNT);
    let list = hosts.kiln(&["ps", "--all-hosts", "--output=json"]);
    let list: Value = serde_json::from_str(&list).unwrap();
    let vms = list["vms"].as_array().unwrap().iter();
    let vms: Vec<_> = vms
        .map(|vm| [&vm["host"], &vm["name"], &vm["state"]])
        .collect();
    assert_eq!(
        vms,
        [["fra1", "web", "created"], ["fra2", "web", "running"]]
    );

    let list = hosts.kiln(&["host", "ls", "--output=json"]);
    let list: Value = serde_json::from_str(&list).unwrap();
    let status = &list["hosts"][1]["status"];
    assert_eq!(status["vms"]["running"], 1, "{list}");
    assert!(status["cpu"]["count"].as_u64().unwrap() > 0, "{list}");
    let logs = || hosts.kiln(&["logs", "fra2/web"]);
    wait("the log", || logs().contains("COUNT 3"));
    // The whole command runs on the host.
    assert_eq!(hosts.kiln(&["--host", "fra1", "rm", "web"]), "");
    fra1.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_port_of_the_client_leads_to_a_guest_on_a_host() {
    const SERVER: &str = "busybox mount -t devtmpfs none /dev; busybox mount -t proc none /proc; \
        busybox ip link set lo up; \
        busybox nc -lk -s 127.0.0.1 -p 7001 -e busybox wc -c & exec kiln-agent";
    let hosts = Hosts::new();
    let [fra1, _] = &hosts.hosts;
    fra1.run_script(&["run", "--detach", "--vsock=cid=3"], "web", SERVER);
    let mut command = hosts.command(&["forward", "--wait=60", "fra1/web", "0:7001"]);
    let mut forward = Killed(command.stdout(Stdio::piped()).spawn().unwrap());
    let mut line = [0; 64];
    let size = forward.0.stdout.as_mut().unwrap().read(&mut line).unwrap();
    let line = String::from_utf8_lossy(&line[..size]).into_owned();
    let address = line.split_once(" -> ").unwrap().0;
    for _ in 0..2 {
        let mut client = TcpStream::connect(address).unwrap();
        client.write_all(&[0; 1000]).unwrap();
        // The answer follows the end of the data.
        client.shutdown(std::net::Shutdown::Write).unwrap();
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        assert_eq!(answer, "1000\n");
    }
    // The end of `kiln` ends the processes on the host.
    drop(forward);
    let relays = || {
        let output = Command::new("pgrep")
            .args(["-f", "relay --announce -- web"])
            .output();
        output.unwrap().stdout
    };
    wait("the end of the relays", || relays().is_empty());
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_moves_to_a_host() {
    let hosts = Hosts::new();
    let [fra1, fra2] = &hosts.hosts;
    let script = format!("busybox mount -t tmpfs none /tmp; {AGENT}");
    hosts
        .client
        .run_script(&["run", "--detach", "--vsock=cid=3"], "web", &script);
    let write = "echo kept >/tmp/file";
    hosts.kiln(&["exec", "--wait=60", "web", "--", "sh", "-c", write]);
    wait_for_vm(fra1, "moved");
    assert_eq!(hosts.kiln(&["migrate", "web", "fra1/moved"]), "moved\n");
    hosts.client.expect_no_vms();
    let read = ["exec", "fra1/moved", "--", "cat", "/tmp/file"];
    assert_eq!(hosts.kiln(&read), "kept\n");

    // The client is not a part of a migration between two hosts.
    wait_for_vm(fra2, "moved");
    let refused = hosts.try_kiln(&["migrate", "fra1/moved", "fra2/moved"]);
    assert_eq!(refused.code, Some(2), "{refused:?}");
    let fix = "kiln --host fra1 migrate moved fra2/moved";
    assert!(refused.error.contains(fix), "{refused:?}");
    assert_eq!(fra1.list(), [("moved".to_owned(), "running".to_owned())]);
    // No list contains a process that still waits for its VM.
    fra2.kiln(&["rm", "moved"]);
    fra2.expect_no_vms();
}
