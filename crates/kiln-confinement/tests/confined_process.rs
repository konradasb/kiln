//! Tests of the permitted and the denied actions of a confined process on macOS.
//!
//! The confinement applies to a whole process and cannot be removed. Each test therefore runs in a
//! separate process: this test program, started again with the kind of its confinement.
#![cfg(target_os = "macos")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "a request without a safe interface")]

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, symlink};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::channel;
use std::{env, thread};

use kiln_confinement::{Confinement, Removal, ThreadKind};
use kiln_test_files::TestDirectory;
use rustix::process::{getppid, test_kill_process};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};

/// The environment variables of a child process: its kind of thread, a directory that belongs to
/// the test, and the address of a TCP server.
const KIND: &str = "KILN_CONFINEMENT_TEST_KIND";
const DIRECTORY: &str = "KILN_CONFINEMENT_TEST_DIRECTORY";
const SERVER: &str = "KILN_CONFINEMENT_TEST_SERVER";

/// The kinds of threads that control a process, by name.
const CONTROLLING: [(&str, ThreadKind); 4] = [
    ("control", ThreadKind::Control),
    ("hotplug", ThreadKind::HotplugControl),
    ("forking", ThreadKind::ForkingControl),
    ("gateway", ThreadKind::Gateway),
];

/// Starts this program again to run one of the tests below.
fn run_in_other_process(test: &str, kind: &str) {
    let directory = TestDirectory::new("confined");
    for name in ["secret", "own", "neighbour"] {
        fs::write(directory.join(name), "content").unwrap();
    }
    fs::create_dir(directory.join("own-directory")).unwrap();
    symlink(".", directory.join("link")).unwrap();
    let _sockets = ["permitted", "other"].map(|name| UnixListener::bind(directory.join(name)));
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(KIND, kind)
        .env(DIRECTORY, &*directory)
        .env(SERVER, server.local_addr().unwrap().to_string())
        .output()
        .unwrap();
    assert!(output.status.success(), "{kind}: {output:?}");
}

/// Returns the kind, the directory and the server for this process, or `None` if
/// [`run_in_other_process`] did not start it.
fn task() -> Option<(String, PathBuf, SocketAddr)> {
    let kind = env::var(KIND).ok()?;
    let directory = env::var_os(DIRECTORY).unwrap().into();
    let server = env::var(SERVER).unwrap().parse().unwrap();
    Some((kind, directory, server))
}

/// Returns the kind of thread with a name. All kinds that do not control a process are equal.
fn kind_of(name: &str) -> ThreadKind {
    let mut kinds = CONTROLLING.into_iter();
    let found = kinds.find(|(other, _)| *other == name);
    found.map_or(ThreadKind::Worker, |(_, kind)| kind)
}

/// Attempts what a compromised thread could try.
fn attack(directory: &Path, server: SocketAddr) -> Vec<(&'static str, io::Result<()>)> {
    let secret = directory.join("secret");
    let new = directory.join("new");
    let mut writable = File::options();
    writable.write(true);
    vec![
        ("read a file", File::open(&secret).map(drop)),
        ("examine a file", fs::metadata(&secret).map(drop)),
        ("list a directory", fs::read_dir(directory).map(drop)),
        ("change a file", writable.open(&secret).map(drop)),
        ("create a file", File::create(&new).map(drop)),
        ("create a directory", fs::create_dir(directory.join("d"))),
        (
            "link to a file",
            fs::hard_link(&secret, directory.join("h")),
        ),
        (
            "start a program",
            Command::new("/usr/bin/true").status().map(drop),
        ),
        ("connect to a server", TcpStream::connect(server).map(drop)),
        (
            "accept connections",
            TcpListener::bind("127.0.0.1:0").map(drop),
        ),
        (
            "use UDP",
            UdpSocket::bind("127.0.0.1:0").and_then(|socket| socket.connect(server)),
        ),
        (
            "connect to a socket",
            UnixStream::connect(directory.join("other")).map(drop),
        ),
        (
            "create a socket",
            UnixListener::bind(directory.join("s")).map(drop),
        ),
        ("signal another process", signal_parent()),
        (
            "rename a file",
            fs::rename(&secret, directory.join("renamed")),
        ),
        (
            "remove a file",
            fs::remove_file(directory.join("neighbour")),
        ),
    ]
}

/// Checks whether this process may send signals to its parent.
fn signal_parent() -> io::Result<()> {
    Ok(test_kill_process(getppid().unwrap())?)
}

/// Runs only in a process of another test. The thread of the attack exists before the confinement,
/// as the threads of a VM do.
#[test]
fn attack_from_an_earlier_thread() {
    let Some((name, directory, server)) = task() else {
        return;
    };
    let (start, started) = channel();
    let attacker = thread::spawn(move || {
        started.recv().unwrap();
        attack(&directory, server)
    });
    Confinement::new(kind_of(&name)).unwrap().apply().unwrap();
    start.send(()).unwrap();
    for (action, result) in attacker.join().unwrap() {
        if name == "worker" {
            assert!(result.is_ok(), "{action}: {result:?}");
        } else {
            let error = result.expect_err(action);
            assert_eq!(
                error.kind(),
                ErrorKind::PermissionDenied,
                "{action}: {error}"
            );
        }
    }
}

#[test]
fn a_compromised_process_cannot_leave_its_confinement() {
    for (kind, _) in CONTROLLING {
        run_in_other_process("attack_from_an_earlier_thread", kind);
    }
}

/// This shows that the attacks fail because of the confinement.
#[test]
fn a_thread_that_does_not_control_its_process_is_not_confined() {
    run_in_other_process("attack_from_an_earlier_thread", "worker");
}

/// Runs only in a process of another test.
#[test]
fn work_of_a_confined_process() {
    let Some((name, directory, _)) = task() else {
        return;
    };
    let secret = directory.join("secret");
    let mut open = File::options()
        .read(true)
        .write(true)
        .open(&secret)
        .unwrap();
    let listener = UnixListener::bind(directory.join("api")).unwrap();
    let mut client = UnixStream::connect(directory.join("api")).unwrap();
    let confinement = Confinement::with_host_sockets(kind_of(&name)).unwrap();
    // The rules also apply to paths with symbolic links.
    let linked = directory.join("link");
    let confinement = confinement.allow_host_socket(&linked.join("permitted"));
    let confinement = confinement.unwrap();
    let confinement = confinement.allow_removal(Removal::Files, &linked.join("own"));
    let confinement = confinement.unwrap();
    let own_directory = directory.join("own-directory");
    let confinement = confinement.allow_removal(Removal::Directories, &own_directory);
    confinement.unwrap().apply().unwrap();

    let mut text = String::new();
    open.read_to_string(&mut text).unwrap();
    assert_eq!(text, "content");
    open.write_all(b"more").unwrap();
    rustix::fs::fsync(&open).unwrap();
    client.write_all(b"request").unwrap();
    let (mut connection, _) = listener.accept().unwrap();
    let mut request = [0; 7];
    connection.read_exact(&mut request).unwrap();
    thread::spawn(|| drop(vec![1_u8; 1 << 24])).join().unwrap();

    UnixStream::connect(directory.join("permitted")).unwrap();
    let other = UnixStream::connect(directory.join("other")).unwrap_err();
    assert_eq!(other.kind(), ErrorKind::PermissionDenied);
    fs::remove_file(directory.join("own")).unwrap();
    fs::remove_dir(own_directory).unwrap();
    let neighbour = fs::remove_file(directory.join("neighbour")).unwrap_err();
    assert_eq!(neighbour.kind(), ErrorKind::PermissionDenied);
}

#[test]
fn a_confined_process_can_do_its_work() {
    for (kind, _) in CONTROLLING {
        run_in_other_process("work_of_a_confined_process", kind);
    }
}

/// Returns the device file of a new terminal, and the file that keeps it alive.
fn terminal() -> (File, OwnedFd) {
    let controller = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&controller).unwrap();
    unlockpt(&controller).unwrap();
    let path = ptsname(&controller, Vec::new()).unwrap();
    let mut open = File::options();
    let open = open.read(true).write(true).custom_flags(libc::O_NOCTTY);
    let terminal = open.open(OsStr::from_bytes(path.to_bytes())).unwrap();
    (terminal, controller)
}

/// Runs only in a process of another test. A shell would execute simulated input after the end of
/// this process.
#[test]
fn use_of_a_terminal() {
    if task().is_none() {
        return;
    }
    let (terminal, _controller) = terminal();
    let settings = tcgetattr(&terminal).unwrap();
    let simulate_input = || {
        let input = b'x';
        // SAFETY: the request reads one byte.
        let result = unsafe { libc::ioctl(terminal.as_raw_fd(), libc::TIOCSTI, &raw const input) };
        assert_eq!(result, -1);
        io::Error::last_os_error().raw_os_error()
    };
    // The kernel refuses a terminal that does not control this process, but for another reason.
    assert_eq!(simulate_input(), Some(libc::EACCES));
    let confinement = Confinement::new(ThreadKind::Control).unwrap();
    confinement.apply().unwrap();
    tcsetattr(&terminal, OptionalActions::Now, &settings).unwrap();
    assert_eq!(simulate_input(), Some(libc::EPERM));
}

#[test]
fn a_confined_process_restores_its_terminal_but_simulates_no_input() {
    run_in_other_process("use_of_a_terminal", "control");
}

/// Runs only in a process of another test.
#[test]
fn second_confinement() {
    if task().is_none() {
        return;
    }
    let [first, second] = [ThreadKind::Gateway, ThreadKind::Control];
    Confinement::new(first).unwrap().apply().unwrap();
    let error = Confinement::new(second).unwrap().apply().unwrap_err();
    let error = error.to_string();
    assert!(error.contains("rejected the sandbox profile"), "{error}");
    File::open("/dev/null").unwrap_err();
}

/// This also prevents a compromised process from replacing its profile with a wider one.
#[test]
fn a_second_profile_is_rejected() {
    run_in_other_process("second_confinement", "gateway");
}

/// Runs only in a process of another test. The rules are those of another process, as for the
/// children of a VM.
#[test]
fn fork_of_a_confined_process() {
    let Some((name, directory, _)) = task() else {
        return;
    };
    let confinement = Confinement::new(kind_of(&name)).unwrap();
    let rules = confinement.rules().unwrap().to_vec();
    Confinement::from_rules(rules).apply().unwrap();
    // SAFETY: the child calls only functions that are safe after the fork of a process with several
    // threads, because the allocator of macOS supports forks.
    let child = unsafe { libc::fork() };
    if child == 0 {
        let is_confined = File::open(directory.join("secret")).is_err();
        // SAFETY: the call ends only the child.
        unsafe { libc::_exit(is_confined.into()) };
    }
    if name != "forking" {
        assert_eq!(child, -1, "{name}");
        return;
    }
    let mut status = 0;
    // SAFETY: the call writes one number.
    let waited = unsafe { libc::waitpid(child, &raw mut status, 0) };
    assert_eq!(waited, child);
    assert_eq!(
        (libc::WIFEXITED(status), libc::WEXITSTATUS(status)),
        (true, 1)
    );
}

#[test]
fn only_the_process_of_a_forkable_vm_can_fork_and_its_child_is_confined() {
    for (kind, _) in CONTROLLING {
        run_in_other_process("fork_of_a_confined_process", kind);
    }
}
