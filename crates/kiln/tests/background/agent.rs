//! Tests of `kiln exec` and `kiln cp` with the guest agent.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::{Command, Stdio};

use kiln_lab_files::{end_of, output_of, wait_until};
use nix::sched::{CloneFlags, unshare};

use crate::kill;
use crate::networks::greeting;
use crate::user::{Outcome, User};

/// A guest script that only runs the agent.
const AGENT: &str = "busybox mount -t devtmpfs none /dev; busybox mkdir /dev/pts; \
    busybox mount -t devpts none /dev/pts; busybox mount -t proc none /proc; \
    busybox mount -t tmpfs none /tmp; echo READY; exec kiln-agent";

/// Returns a user with a VM that runs the guest agent.
fn user_with_agent() -> User {
    let user = User::new();
    let how = ["run", "--detach", "--vsock=cid=5"];
    user.run_script(&how, "web", AGENT);
    user
}

/// Runs a script in the guest, and returns its output.
fn script(user: &User, script: &str) -> String {
    user.kiln(&["exec", "web", "--", "sh", "-c", script])
}

/// Runs a command with this input, and returns its output.
fn with_input(mut command: Command, input: &[u8]) -> Vec<u8> {
    let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut to_child = child.stdin.take().unwrap();
    let input = input.to_vec();
    let writer = std::thread::spawn(move || to_child.write_all(&input).unwrap());
    let output = output_of(child).unwrap();
    writer.join().unwrap();
    assert!(output.status.success());
    output.stdout
}

#[test]
#[ignore = "needs a lab host"]
fn a_forked_child_gets_a_new_host_name_and_new_addresses() {
    // This thread and its child processes have a private network namespace as their host.
    unshare(CloneFlags::CLONE_NEWNET).unwrap();
    let user = User::new();
    let how = [
        "run",
        "--detach",
        "--vsock=cid=5",
        "--net=backend=automatic",
        "--set=lifecycle.forkable=true",
    ];
    let greet = "busybox nc -lk -p 7000 -e busybox hostname &";
    user.run_script(&how, "web", &format!("{greet} {AGENT}"));
    let identity = "hostname; ip link show eth0; ip -4 addr show eth0";
    let before = script(&user, &format!("hostname web; {identity}"));

    user.kiln(&["fork", "web"]);
    let change = "hostname web-1; ip link set eth0 address 02:00:00:00:00:09; \
        ip addr add 10.9.9.9/24 dev eth0;";
    let change = format!("{change} {identity}");
    let child = user.kiln(&["exec", "web-1", "--", "sh", "-c", &change]);
    for new in ["web-1\n", " 02:00:00:00:00:09 ", " 10.9.9.9/24 "] {
        assert!(child.contains(new) && !before.contains(new), "{child}");
    }
    assert_eq!(script(&user, identity), before);

    // The host can also reach the child at its new address.
    let address = user.inspect("web-1")["addresses"]["net0"].take();
    assert_eq!(greeting(address.as_str().unwrap()), "web-1\n");
}

#[test]
#[ignore = "needs a lab host"]
fn exec_preserves_streams_and_exit_codes() {
    let user = user_with_agent();
    // The guest is still booting.
    assert_eq!(user.kiln(&["exec", "web", "--", "echo", "a  b"]), "a  b\n");
    // The user needs no entry in the database of the guest.
    let ids = "echo $(busybox id -u) $(busybox id -g) $(busybox id -G)";
    let ids = user.kiln(&["exec", "--user=4000:50", "web", "--", "sh", "-c", ids]);
    assert_eq!(ids, "4000 50 50\n");
    let nobody = user.try_kiln(&["exec", "--user=", "web", "--", "true"]);
    assert_eq!(nobody.code, Some(125));

    let both = [
        "exec",
        "web",
        "--",
        "sh",
        "-c",
        "echo out; echo err >&2; exit 3",
    ];
    let outcome = user.try_kiln(&both);
    assert_eq!(outcome.code, Some(3));
    assert_eq!((&*outcome.output, &*outcome.error), ("out\n", "err\n"));
    let killed = user.try_kiln(&["exec", "web", "--", "sh", "-c", "kill -9 $$"]);
    assert_eq!(killed.code, Some(137));

    // The disk of the user is full.
    let mut full = user.command(&["exec", "web", "--", "echo", "output"]);
    full.stdout(File::create("/dev/full").unwrap());
    assert_eq!(
        end_of(&mut full.spawn().unwrap()).unwrap().code(),
        Some(125)
    );

    // The program must not take an input that cannot be read for a complete one.
    let mut unreadable = user.command(&["exec", "web", "--", "cat"]);
    unreadable.stdin(File::open("/").unwrap());
    assert_eq!(
        end_of(&mut unreadable.spawn().unwrap()).unwrap().code(),
        Some(125)
    );

    user.expect_failure(&["exec", "web", "--", "nothing"], 125, "KILN-E0905");
    user.expect_failure(&["exec", "web", "--", "/etc"], 125, "KILN-E0905");
    user.expect_failure(
        &["exec", "-u", "who", "web", "--", "id"],
        125,
        "the user `who` does not exist",
    );
    let elsewhere = ["exec", "-e", "A=b", "-d", "/tmp", "web", "--", "sh", "-c"];
    let elsewhere = [&elsewhere[..], &["echo $A $PWD $HOME $USER"]].concat();
    assert_eq!(user.kiln(&elsewhere), "b /tmp / root\n");
}

#[test]
#[ignore = "needs a lab host"]
fn input_and_output_are_streamed_concurrently() {
    let user = user_with_agent();
    let input: Vec<u8> = (0..=250).cycle().take(5_000_000).collect();
    let output = with_input(user.command(&["exec", "web", "--", "cat"]), &input);
    assert!(output == input, "{} bytes came back", output.len());
    // The command does not read all of its input.
    let output = with_input(
        user.command(&["exec", "web", "--", "head", "-c", "3"]),
        b"abcdef",
    );
    assert_eq!(output, b"abc");
    // Remaining background processes do not delay the end of the command.
    assert_eq!(script(&user, "sleep 1000 & echo done"), "done\n");
}

#[test]
#[ignore = "needs a lab host"]
fn exec_supports_a_terminal() {
    let user = user_with_agent();
    let shell = ["exec", "--terminal=always", "web", "--", "sh"];
    let input = b"busybox tty; busybox stty size; echo $((6 * 7))\nexit 4\n";
    let mut command = user.command(&shell);
    let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.spawn().unwrap();
    child.stdin.as_mut().unwrap().write_all(input).unwrap();
    let output = output_of(child).unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(4), "{text}");
    for expected in ["/dev/pts/0\r\n", "24 80\r\n", "42\r\n"] {
        assert!(text.contains(expected), "{expected:?}: {text:?}");
    }

    // The reason is not a missing program.
    script(&user, "busybox umount /dev/pts");
    let outcome = Outcome::of(user.command(&shell));
    assert!(outcome.error.contains("mounted /dev/pts"), "{outcome:?}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_command_ends_with_its_client() {
    let user = user_with_agent();
    let sleeping = || script(&user, "ps | grep -c '[s]leep 777' || true");
    let mut child = user.command(&["exec", "web", "--", "sleep", "777"]);
    let mut child = child.spawn().unwrap();
    wait_until("it sleeps", || sleeping() == "1\n");
    kill(&child.id().into());
    end_of(&mut child).unwrap();
    wait_until("the command has ended", || sleeping() == "0\n");
}

#[test]
#[ignore = "needs a lab host"]
fn files_are_copied_in_both_directions() {
    let user = user_with_agent();
    let at = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let content: Vec<u8> = (0..=250).cycle().take(3_000_000).collect();
    fs::create_dir_all(at("site/pages")).unwrap();
    fs::write(at("site/pages/large"), &content).unwrap();
    fs::write(at("site/run"), "echo it runs\n").unwrap();
    fs::set_permissions(at("site/run"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("pages/large", at("site/link")).unwrap();

    user.kiln(&["cp", &at("site"), "web:/tmp"]);
    assert_eq!(script(&user, "/bin/sh /tmp/site/run"), "it runs\n");
    let size = script(&user, "wc -c < /tmp/site/link; ls -l /tmp/site/run");
    assert!(size.starts_with("3000000\n-rwxr-xr-x"), "{size}");

    user.kiln(&["cp", "web:/tmp/site", &at("back")]);
    assert_eq!(fs::read(at("back/pages/large")).unwrap(), content);
    assert_eq!(fs::read(at("back/link")).unwrap(), content);
    user.kiln(&["cp", "web:/tmp/site/run", &at("back/pages")]);
    assert_eq!(fs::read(at("back/pages/run")).unwrap(), b"echo it runs\n");

    user.expect_failure(&["cp", "web:/nothing", &at("x")], 1, "KILN-E0905");
    script(&user, "head -c 3145728 /dev/zero > /tmp/large");
    let limited = ["cp", "--max-size=2MiB", "web:/tmp/large", &at("large")];
    user.expect_failure(&limited, 1, "KILN-E0910");
    assert!(fs::metadata(at("large")).unwrap().len() <= 2 << 20);
    user.kiln(&["cp", "--max-size=3MiB", "web:/tmp/large", &at("large")]);
    user.expect_failure(&["cp", &at("nothing"), "web:/tmp"], 1, "KILN-E0906");
    user.expect_failure(
        &["cp", &at("site"), "web:/sbin"],
        1,
        "Read-only file system",
    );
    File::open(at("x")).unwrap_err();
}

/// A user of the guest can create links in a directory that the operator copies to or from. The
/// agent runs as root, and `kiln` as the operator.
#[test]
#[ignore = "needs a lab host"]
fn copies_do_not_follow_the_links_of_a_guest_user_to_files_of_others() {
    let user = user_with_agent();
    let at = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    fs::write(at("file"), "copied\n").unwrap();
    script(
        &user,
        "set -e; mkdir -p /tmp/root /tmp/user/own; cd /tmp/user; \
         busybox ln -s /tmp/root away; busybox ln -s own current; \
         busybox chown -hR 1000:1000 /tmp/user; busybox ln -s /tmp/root official",
    );

    // To the guest: a link of the user leads only to directories of the user.
    for to in ["/tmp/user/away", "/tmp/user/away/", "/tmp/user/away/new"] {
        let copy = ["cp", &at("file"), &format!("web:{to}")];
        user.expect_failure(&copy, 1, "of another user");
    }
    assert_eq!(script(&user, "ls /tmp/root"), "");
    user.kiln(&["cp", &at("file"), "web:/tmp/user/current"]);
    user.kiln(&["cp", &at("file"), "web:/tmp/user/official"]);
    let copies = script(&user, "cat /tmp/user/own/file /tmp/root/file");
    assert_eq!(copies, "copied\ncopied\n");

    // To the host: a link stays a link, and a later copy does not write through it.
    fs::create_dir(at("outside")).unwrap();
    fs::create_dir(at("copies")).unwrap();
    let create_link = format!(
        "mkdir /tmp/tree; busybox ln -s {} /tmp/tree/pages",
        at("outside")
    );
    script(&user, &create_link);
    let copy = ["cp", "web:/tmp/tree", &at("copies")];
    user.kiln(&copy);
    let link = fs::read_link(at("copies/tree/pages")).unwrap();
    assert_eq!(link.to_str().unwrap(), at("outside"));
    script(
        &user,
        "cd /tmp/tree; busybox rm pages; mkdir pages; echo escaped > pages/file",
    );
    user.expect_failure(&copy, 1, "pages");
    assert_eq!(fs::read_dir(at("outside")).unwrap().count(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn a_missing_agent_is_reported() {
    let user = User::new();
    let how = ["run", "--detach", "--vsock=cid=5"];
    user.run_script(&how, "web", "sleep 1000");
    let command = ["exec", "--wait=1", "web", "--", "true"];
    user.expect_failure(&command, 125, "KILN-E0904");
    user.kiln(&["pause", "web"]);
    user.expect_failure(&command, 125, "kiln resume web");
    user.run_script(&["run", "--detach"], "alone", "sleep 1000");
    user.expect_failure(&["exec", "alone", "--", "true"], 125, "--vsock");
    user.expect_failure(&["exec", "nobody", "--", "true"], 125, "KILN-E03");
}

#[test]
#[ignore = "needs a lab host"]
fn many_commands_run_at_once() {
    let user = user_with_agent();
    let limit = script(&user, "ulimit -Sn");
    assert_eq!(limit, "1024\n");
    // Their descriptors in the agent exceed this limit.
    let mut commands = Vec::new();
    for _ in 0..180 {
        let mut command = user.command(&["exec", "web", "--", "sh", "-c", "echo ready; read end"]);
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut line = [0; 6];
        let started = child.stdout.as_mut().unwrap().read_exact(&mut line);
        started.unwrap_or_else(|_| panic!("only {} commands run", commands.len()));
        commands.push(child);
    }
    for child in &mut commands {
        // The end of its input ends each command.
        drop(child.stdin.take());
        child.wait().unwrap();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn input_without_a_line_feed_ends_a_command_with_a_terminal() {
    let user = user_with_agent();
    let command = user.command(&["exec", "--terminal=always", "web", "--", "cat"]);
    let output = with_input(command, b"incomplete");
    assert!(output.starts_with(b"incomplete"), "{output:?}");
}
